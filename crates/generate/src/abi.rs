//! Call ABI records lowered to Cranelift signatures (S1 task 14).
//!
//! The producer supplies register shapes and C default argument promotions.

use cranelift_codegen::ir::{AbiParam, ArgumentPurpose, Signature, Type, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, Convention, Extension, PassMode};
use instance::layout::{LayoutId, LayoutTable, Repr, Tail};
use receipt::capability::capability_for_generate_construct;
use target_lexicon::{Architecture, CallingConvention, Triple};

use crate::lower::{Lowered, register_type, scalar_type, scalar_value_type, unsupported};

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
    /// An outgoing scalar widened by the recorded C default promotion.
    Promoted {
        from: Type,
        to: Type,
        extension: Extension,
    },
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
    /// The vector-register count in AL, only for System V variadic calls.
    pub vector_registers: Option<u8>,
}

/// Lowers one ABI record.
pub(crate) fn lower(
    record: &AbiRecord,
    layouts: &LayoutTable,
    default_call_conv: CallConv,
    triple: &Triple,
) -> Lowered<CallSignature> {
    let conv = call_conv(record.convention, default_call_conv)?;
    let target = register_target(layouts, triple, conv, record)?;
    let mut signature = Signature::new(conv);
    let (ret, returns) = register(&record.ret, RegisterRole::Return, target)?;
    let indirect_return = matches!(ret, Passing::Indirect { .. });
    if indirect_return {
        let hidden = returns.first().copied().ok_or_else(unsupported)?;
        signature.params.push(hidden);
    } else {
        signature.returns.extend(returns);
    }
    let (integer_capacity, float_capacity) = argument_capacities(triple);
    let mut register_state = registers::ArgumentRegisterState {
        integer_slots: u32::from(indirect_return && target.fixed_stack_arguments),
        float_slots: 0,
        integer_capacity,
        float_capacity,
        integer_abi: integer_register_abi(triple, conv),
        spilled_wide_boundary: false,
        windows_wide_spill_padding: 0,
    };
    let args = lower_arguments(record, &mut signature, &mut register_state, target)?;
    Ok(CallSignature {
        vector_registers: record
            .variadic
            .then(|| crate::variadic::vector_registers(&signature.params)),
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

#[derive(Clone, Copy)]
struct RegisterTarget<'a> {
    layouts: &'a LayoutTable,
    fixed_stack_arguments: bool,
    consecutive_float_casts: bool,
    linux_sysv: bool,
}

fn register_target<'a>(
    layouts: &'a LayoutTable,
    triple: &Triple,
    conv: CallConv,
    record: &AbiRecord,
) -> Lowered<RegisterTarget<'a>> {
    let target = RegisterTarget {
        layouts,
        fixed_stack_arguments: fixed_stack_argument_target(triple, conv),
        consecutive_float_casts: matches!(triple.architecture, Architecture::Aarch64(_)),
        linux_sysv: conv == CallConv::SystemV && crate::variadic::supported(triple),
    };
    if record.variadic && !target.linux_sysv {
        return Err(capability_for_generate_construct("c-variadic-call"));
    }
    Ok(target)
}

fn lower_arguments(
    record: &AbiRecord,
    signature: &mut Signature,
    state: &mut registers::ArgumentRegisterState,
    target: RegisterTarget<'_>,
) -> Lowered<Vec<Passing>> {
    let mut args = Vec::with_capacity(record.args.len());
    let fixed = usize::try_from(record.fixed_count).map_err(|_| unsupported())?;
    for (index, arg) in record.args.iter().enumerate() {
        let (mut passing, mut params) = register(arg, RegisterRole::Argument, target)?;
        if let Some(extra) = index.checked_sub(fixed)
            && let Some(scalar) = record.promoted.get(extra).copied().flatten()
        {
            passing = crate::variadic::promote(passing, &mut params, scalar)?;
        }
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
    role: RegisterRole,
    target: RegisterTarget<'_>,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    let layouts = target.layouts;
    match arg.mode {
        PassMode::Ignore => Ok((Passing::Ignore, Vec::new())),
        PassMode::Direct(extension) => direct_register(arg, target, extension),
        PassMode::Pair(first_extension, second_extension) => {
            pair_register(arg, layouts, first_extension, second_extension)
        }
        PassMode::Indirect {
            stack_align,
            unsized_meta,
        } if role == RegisterRole::Argument => {
            indirect_register(arg, target, stack_align, unsized_meta)
        }
        PassMode::Indirect {
            stack_align,
            unsized_meta,
        } if role == RegisterRole::Return => {
            indirect_return_register(arg, target, stack_align, unsized_meta)
        }
        PassMode::Cast { pad_i32, ref cast } => {
            cast::cast_register(arg, layouts, pad_i32, cast, target.consecutive_float_casts)
        }
        PassMode::Indirect { .. } => Err(unsupported()),
    }
}

fn direct_register(
    arg: &ArgAbi,
    target: RegisterTarget<'_>,
    extension: Extension,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    let layout = target.layouts.get(arg.layout).ok_or_else(unsupported)?;
    let ty = if target.linux_sysv && matches!(layout.repr, Repr::Vector { .. }) {
        register_type(layout)?
    } else {
        scalar_type(layout)?.ok_or_else(unsupported)?
    };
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
    target: RegisterTarget<'_>,
    stack_align: Option<u64>,
    unsized_meta: bool,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    indirect_memory_layout(arg, target, unsized_meta)?;
    if stack_align.is_none() {
        let passing = Passing::Indirect { layout: arg.layout };
        return Ok((passing, vec![AbiParam::new(types::I64)]));
    }
    fixed_stack_register(
        arg,
        target.layouts,
        stack_align,
        target.fixed_stack_arguments,
    )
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
    target: RegisterTarget<'_>,
    stack_align: Option<u64>,
    unsized_meta: bool,
) -> Lowered<(Passing, Vec<AbiParam>)> {
    if stack_align.is_some() {
        return Err(unsupported());
    }
    indirect_memory_layout(arg, target, unsized_meta)?;
    let passing = Passing::Indirect { layout: arg.layout };
    let hidden = AbiParam::special(types::I64, ArgumentPurpose::StructReturn);
    Ok((passing, vec![hidden]))
}

fn indirect_memory_layout(
    arg: &ArgAbi,
    target: RegisterTarget<'_>,
    unsized_meta: bool,
) -> Lowered<()> {
    if unsized_meta {
        return Err(unsupported());
    }
    let layout = target.layouts.get(arg.layout).ok_or_else(unsupported)?;
    let sized = match layout.repr {
        Repr::Memory(Tail::Sized) => true,
        Repr::Vector { .. } => target.linux_sysv,
        _ => false,
    };
    if !sized || layout.size == 0 {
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
