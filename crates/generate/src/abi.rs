//! Call ABI records lowered to Cranelift signatures (S1 task 14).
//!
//! Values that are ignored, passed in one scalar register, passed in two
//! scalar registers or passed behind pointer-indirect sized memory have a
//! lowering. Every other pass mode returns `generate.unknown`.

use cranelift_codegen::ir::{AbiParam, ArgumentPurpose, Signature, Type, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, Convention, Extension, PassMode};
use instance::layout::{LayoutId, LayoutTable, Repr, Tail};
use receipt::capability::capability_for_generate_construct;
use target_lexicon::{Architecture, Triple};

use crate::lower::{Lowered, scalar_type, scalar_value_type, unsupported};

mod cast;
mod registers;

pub(crate) use cast::CastPlan;

/// How one ABI value is passed in machine registers.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Passing {
    /// The value is ignored.
    Ignore,
    /// The value occupies one scalar register.
    One(Type),
    /// The value occupies two scalar registers in order.
    Pair(Type, Type),
    /// The value memory is reinterpreted as scalar machine pieces.
    Cast(CastPlan),
    /// The value is passed behind one pointer to caller-owned temporary memory.
    Indirect {
        /// The memory layout behind the pointer.
        layout: LayoutId,
    },
}

/// A call signature with the register passing shape of each record argument.
pub(crate) struct CallSignature {
    /// The Cranelift signature.
    pub signature: Signature,
    /// The register passing shape of each record argument.
    pub args: Vec<Passing>,
    /// The register passing shape of the return value.
    pub ret: Passing,
}

/// Lowers one ABI record.
pub(crate) fn lower(
    record: &AbiRecord,
    layouts: &LayoutTable,
    default_call_conv: CallConv,
    triple: &Triple,
) -> Lowered<CallSignature> {
    if record.variadic {
        return Err(capability_for_generate_construct("c-variadic-call"));
    }
    let conv = call_conv(record.convention, default_call_conv)?;
    let mut signature = Signature::new(conv);
    let sysv_x86_64 = triple.architecture == Architecture::X86_64 && conv == CallConv::SystemV;
    let (ret, returns) = register(&record.ret, layouts, RegisterRole::Return)?;
    let indirect_return = matches!(ret, Passing::Indirect { .. });
    if indirect_return {
        let hidden = returns.first().copied().ok_or_else(unsupported)?;
        signature.params.push(hidden);
    } else {
        signature.returns.extend(returns);
    }
    let (integer_capacity, float_capacity) = argument_capacities(triple);
    let mut register_state = ArgumentRegisterState {
        integer_slots: u32::from(indirect_return && sysv_x86_64),
        float_slots: 0,
        integer_capacity,
        float_capacity,
        sysv_x86_64,
        aarch64: matches!(triple.architecture, Architecture::Aarch64(_)),
        align_wide_integer: aligns_wide_integer(triple, conv),
        spilled_wide_boundary: false,
    };
    let args = lower_arguments(record, layouts, &mut signature, &mut register_state)?;
    Ok(CallSignature {
        signature,
        args,
        ret,
    })
}

fn aligns_wide_integer(triple: &Triple, conv: CallConv) -> bool {
    matches!(triple.architecture, Architecture::Aarch64(_)) && conv != CallConv::AppleAarch64
}

fn argument_capacities(triple: &Triple) -> (u32, u32) {
    if matches!(triple.architecture, Architecture::Aarch64(_)) {
        return (
            registers::AARCH64_INTEGER_ARGUMENT_REGISTERS,
            registers::AARCH64_FLOAT_ARGUMENT_REGISTERS,
        );
    }
    (
        registers::SYSV_X64_INTEGER_ARGUMENT_REGISTERS,
        registers::SYSV_X64_FLOAT_ARGUMENT_REGISTERS,
    )
}

struct ArgumentRegisterState {
    integer_slots: u32,
    float_slots: u32,
    integer_capacity: u32,
    float_capacity: u32,
    sysv_x86_64: bool,
    aarch64: bool,
    align_wide_integer: bool,
    spilled_wide_boundary: bool,
}

fn lower_arguments(
    record: &AbiRecord,
    layouts: &LayoutTable,
    signature: &mut Signature,
    state: &mut ArgumentRegisterState,
) -> Lowered<Vec<Passing>> {
    let mut args = Vec::with_capacity(record.args.len());
    for arg in &record.args {
        let (mut passing, mut params) = register(arg, layouts, RegisterRole::Argument)?;
        let forced_stack = registers::force_uniform_word_cast_stack(
            &mut passing,
            &mut params,
            &mut state.integer_slots,
            state.integer_capacity,
            state.aarch64,
        );
        if !forced_stack
            && registers::wide_integer_boundary(
                passing,
                &mut state.integer_slots,
                &mut state.float_slots,
                state.integer_capacity,
                state.float_capacity,
                state.sysv_x86_64,
                state.aarch64,
                state.align_wide_integer,
                &mut state.spilled_wide_boundary,
            )
        {
            return Err(unsupported());
        }
        signature.params.extend(params);
        args.push(passing);
    }
    Ok(args)
}

fn call_conv(convention: Convention, default: CallConv) -> Lowered<CallConv> {
    match convention {
        Convention::Rust | Convention::C | Convention::Cold => Ok(default),
        Convention::SysV64 => Ok(CallConv::SystemV),
        Convention::Win64 => Ok(CallConv::WindowsFastcall),
        Convention::PreserveNone => Err(unsupported()),
    }
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum RegisterRole {
    Argument,
    Return,
}

fn register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    role: RegisterRole,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    match arg.mode {
        PassMode::Ignore => Ok((Passing::Ignore, Vec::new())),
        PassMode::Direct(extension) => direct_register(arg, layouts, extension),
        PassMode::Pair(first_extension, second_extension) => {
            pair_register(arg, layouts, first_extension, second_extension)
        }
        PassMode::Indirect {
            stack_align,
            unsized_meta,
        } if role == RegisterRole::Argument => {
            indirect_register(arg, layouts, stack_align, unsized_meta)
        }
        PassMode::Indirect {
            stack_align,
            unsized_meta,
        } if role == RegisterRole::Return => {
            indirect_return_register(arg, layouts, stack_align, unsized_meta)
        }
        PassMode::Cast { pad_i32, ref cast } => cast::cast_register(arg, layouts, pad_i32, cast),
        PassMode::Indirect { .. } => Err(unsupported()),
    }
}

fn direct_register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    extension: Extension,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    let ty = scalar_type(layout)?.ok_or_else(unsupported)?;
    let param = scalar_param(ty, extension);
    Ok((Passing::One(ty), vec![param]))
}

fn pair_register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    first_extension: Extension,
    second_extension: Extension,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    let Repr::ScalarPair(first, second) = layout.repr else {
        return Err(unsupported());
    };
    let first_ty = scalar_value_type(first)?;
    let second_ty = scalar_value_type(second)?;
    if first_ty == types::I128 || second_ty == types::I128 {
        return Err(unsupported());
    }
    let params = vec![
        scalar_param(first_ty, first_extension),
        scalar_param(second_ty, second_extension),
    ];
    Ok((Passing::Pair(first_ty, second_ty), params))
}

fn indirect_register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    stack_align: Option<u64>,
    unsized_meta: bool,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    indirect_memory_layout(arg, layouts, stack_align, unsized_meta)?;
    let passing = Passing::Indirect { layout: arg.layout };
    Ok((passing, vec![AbiParam::new(types::I64)]))
}

fn indirect_return_register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    stack_align: Option<u64>,
    unsized_meta: bool,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    indirect_memory_layout(arg, layouts, stack_align, unsized_meta)?;
    let passing = Passing::Indirect { layout: arg.layout };
    let hidden = AbiParam::special(types::I64, ArgumentPurpose::StructReturn);
    Ok((passing, vec![hidden]))
}

fn indirect_memory_layout(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    stack_align: Option<u64>,
    unsized_meta: bool,
) -> Lowered<()> {
    if stack_align.is_some() || unsized_meta {
        return Err(unsupported());
    }
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    if !matches!(layout.repr, Repr::Memory(Tail::Sized)) || layout.size == 0 {
        return Err(unsupported());
    }
    Ok(())
}

fn scalar_param(ty: Type, extension: Extension) -> AbiParam {
    let param = AbiParam::new(ty);
    match extension {
        Extension::Zero if ty.is_int() => param.uext(),
        Extension::Sign if ty.is_int() => param.sext(),
        Extension::None | Extension::Zero | Extension::Sign => param,
    }
}
