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
use target_lexicon::{Architecture, CallingConvention, Triple};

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
    /// The value bytes are copied into a fixed outgoing stack argument area.
    StackArgument {
        /// The memory layout copied into the stack argument.
        layout: LayoutId,
        /// The rounded byte size copied into the stack argument.
        copy_size: u64,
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
    let sysv_x86_64 = fixed_stack_argument_target(triple, conv);
    let consecutive_float_casts = matches!(triple.architecture, Architecture::Aarch64(_));
    let (ret, returns) = register(
        &record.ret,
        layouts,
        RegisterRole::Return,
        consecutive_float_casts,
        false,
    )?;
    let indirect_return = matches!(ret, Passing::Indirect { .. });
    if indirect_return {
        let hidden = returns.first().copied().ok_or_else(unsupported)?;
        signature.params.push(hidden);
    } else {
        signature.returns.extend(returns);
    }
    let (integer_capacity, float_capacity) = argument_capacities(triple);
    let mut register_state = registers::ArgumentRegisterState {
        integer_slots: u32::from(indirect_return && sysv_x86_64),
        float_slots: 0,
        integer_capacity,
        float_capacity,
        integer_abi: integer_register_abi(triple, conv),
        spilled_wide_boundary: false,
        windows_wide_spill_padding: 0,
    };
    let args = lower_arguments(
        record,
        layouts,
        &mut signature,
        &mut register_state,
        consecutive_float_casts,
        sysv_x86_64,
    )?;
    Ok(CallSignature {
        signature,
        args,
        ret,
    })
}

fn fixed_stack_argument_target(triple: &Triple, conv: CallConv) -> bool {
    triple.architecture == Architecture::X86_64
        && conv == CallConv::SystemV
        && triple.default_calling_convention() == Ok(CallingConvention::SystemV)
}

fn integer_register_abi(triple: &Triple, conv: CallConv) -> registers::IntegerRegisterAbi {
    if triple.architecture == Architecture::X86_64 && conv == CallConv::SystemV {
        return registers::IntegerRegisterAbi::X86_64SysV;
    }
    if !matches!(triple.architecture, Architecture::Aarch64(_)) {
        return registers::IntegerRegisterAbi::Other;
    }
    if conv == CallConv::AppleAarch64 {
        registers::IntegerRegisterAbi::Aarch64Unaligned
    } else if conv == CallConv::WindowsFastcall {
        registers::IntegerRegisterAbi::Aarch64Windows
    } else {
        registers::IntegerRegisterAbi::Aarch64Aligned
    }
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

fn lower_arguments(
    record: &AbiRecord,
    layouts: &LayoutTable,
    signature: &mut Signature,
    state: &mut registers::ArgumentRegisterState,
    consecutive_float_casts: bool,
    fixed_stack_arguments: bool,
) -> Lowered<Vec<Passing>> {
    let mut args = Vec::with_capacity(record.args.len());
    for arg in &record.args {
        let (mut passing, mut params) = register(
            arg,
            layouts,
            RegisterRole::Argument,
            consecutive_float_casts,
            fixed_stack_arguments,
        )?;
        let forced_stack =
            registers::force_uniform_word_cast_stack(&mut passing, &mut params, state);
        if !forced_stack && registers::wide_integer_boundary(passing, state) {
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
    consecutive_float_casts: bool,
    fixed_stack_arguments: bool,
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
        } if role == RegisterRole::Argument => indirect_register(
            arg,
            layouts,
            stack_align,
            unsized_meta,
            fixed_stack_arguments,
        ),
        PassMode::Indirect {
            stack_align,
            unsized_meta,
        } if role == RegisterRole::Return => {
            indirect_return_register(arg, layouts, stack_align, unsized_meta)
        }
        PassMode::Cast { pad_i32, ref cast } => {
            cast::cast_register(arg, layouts, pad_i32, cast, consecutive_float_casts)
        }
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
    fixed_stack_arguments: bool,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    indirect_memory_layout(arg, layouts, unsized_meta)?;
    if stack_align.is_none() {
        let passing = Passing::Indirect { layout: arg.layout };
        return Ok((passing, vec![AbiParam::new(types::I64)]));
    }
    fixed_stack_register(arg, layouts, stack_align, fixed_stack_arguments)
}

fn fixed_stack_register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    stack_align: Option<u64>,
    fixed_stack_arguments: bool,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    if !fixed_stack_arguments {
        return Err(unsupported());
    }
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    let align = stack_align.ok_or_else(unsupported)?;
    if align != layout.align || align > 8 || !align.is_power_of_two() {
        return Err(unsupported());
    }
    let copy_size = layout.size.checked_add(7).ok_or_else(unsupported)? & !7;
    let copy_size32 = u32::try_from(copy_size).map_err(|_| unsupported())?;
    let passing = Passing::StackArgument {
        layout: arg.layout,
        copy_size,
    };
    let param = AbiParam::special(types::I64, ArgumentPurpose::StructArgument(copy_size32));
    Ok((passing, vec![param]))
}

fn indirect_return_register(
    arg: &ArgAbi,
    layouts: &LayoutTable,
    stack_align: Option<u64>,
    unsized_meta: bool,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    if stack_align.is_some() {
        return Err(unsupported());
    }
    indirect_memory_layout(arg, layouts, unsized_meta)?;
    let passing = Passing::Indirect { layout: arg.layout };
    let hidden = AbiParam::special(types::I64, ArgumentPurpose::StructReturn);
    Ok((passing, vec![hidden]))
}

fn indirect_memory_layout(arg: &ArgAbi, layouts: &LayoutTable, unsized_meta: bool) -> Lowered<()> {
    if unsized_meta {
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
