//! Call ABI records lowered to Cranelift signatures (S1 task 14).

use cranelift_codegen::ir::{AbiParam, ArgumentPurpose, Signature, Type, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind};
use instance::layout::{Layout, LayoutTable, Repr, Scalar};
use receipt::capability::{Capability, capability_for_generate_construct};

use crate::lower::{Lowered, ensure, pair_types, register_type, scalar_type, unsupported};

/// The registers of a cast value with their byte offsets in the value; each register carries its declared byte count.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CastPlan {
    pub(crate) regs: Vec<(u64, u64, Type)>,
    pub(crate) size: u64,
}

/// How one record value maps to Cranelift values.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Passing {
    Ignore,
    Direct,
    /// A variadic scalar, widened to the type the callee reads.
    Promoted {
        to: Type,
        signed: bool,
    },
    Pair,
    Cast(CastPlan),
    Indirect,
}

/// A call signature with the plan of each record value.
#[derive(Clone)]
pub(crate) struct CallSignature {
    pub(crate) signature: Signature,
    pub(crate) args: Vec<Passing>,
    pub(crate) ret: Passing,
    pub(crate) can_unwind: bool,
    /// The `AL` value of a variadic call: the vector registers that hold arguments.
    pub(crate) vector_registers: u8,
}

/// Lowers one ABI record. An indirect return is the first parameter.
pub(crate) fn lower(record: &AbiRecord, layouts: &LayoutTable) -> Lowered<CallSignature> {
    let mut signature = Signature::new(call_conv(record.convention)?);
    let indirect_return = matches!(record.ret.mode, PassMode::Indirect { .. });
    if indirect_return {
        let param = AbiParam::special(types::I64, ArgumentPurpose::StructReturn);
        signature.params.push(param);
    }
    let fixed =
        usize::try_from(record.fixed_count).map_err(|_| refusal_capability(record.variadic))?;
    let args = record
        .args
        .iter()
        .enumerate()
        .map(|(index, arg)| {
            let variadic = index.checked_sub(fixed);
            let variadic_extra = is_variadic_extra(record, variadic);
            match variadic.and_then(|index| record.promoted.get(index).copied().flatten()) {
                Some(scalar) => promoted(&mut signature.params, arg, scalar, layouts),
                None => value(&mut signature.params, arg, layouts, variadic_extra),
            }
        })
        .collect::<Lowered<Vec<_>>>()?;
    let ret = if indirect_return {
        Passing::Indirect
    } else {
        value(&mut signature.returns, &record.ret, layouts, false)?
    };
    let vector_registers = if record.variadic {
        crate::variadic::vector_registers(&signature.params)
    } else {
        0
    };
    Ok(CallSignature {
        signature,
        args,
        ret,
        can_unwind: record.can_unwind,
        vector_registers,
    })
}

fn call_conv(convention: Convention) -> Lowered<CallConv> {
    match convention {
        Convention::Rust | Convention::C | Convention::Cold | Convention::SysV64 => {
            Ok(CallConv::SystemV)
        }
        Convention::PreserveNone | Convention::Win64 => {
            Err(capability_for_generate_construct("call"))
        }
    }
}

/// Appends the parameters of one record value.
fn value(
    params: &mut Vec<AbiParam>,
    arg: &ArgAbi,
    layouts: &LayoutTable,
    variadic_extra: bool,
) -> Lowered<Passing> {
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    match &arg.mode {
        PassMode::Ignore => Ok(Passing::Ignore),
        PassMode::Direct(extension) => direct(params, layout, *extension),
        PassMode::Pair(first, second) => pair(params, layout, [*first, *second]),
        PassMode::Cast { pad_i32, cast } => cast_value(params, *pad_i32, cast, variadic_extra),
        PassMode::Indirect {
            stack_align,
            unsized_meta,
        } => indirect(params, layout, *stack_align, *unsized_meta, variadic_extra),
    }
}

fn extended(ty: Type, extension: Extension) -> AbiParam {
    let param = AbiParam::new(ty);
    match extension {
        Extension::Zero if ty.is_int() => param.uext(),
        Extension::Sign if ty.is_int() => param.sext(),
        Extension::None | Extension::Zero | Extension::Sign => param,
    }
}

fn direct(params: &mut Vec<AbiParam>, layout: &Layout, extension: Extension) -> Lowered<Passing> {
    params.push(extended(register_type(layout)?, extension));
    Ok(Passing::Direct)
}

/// A variadic scalar in the register type of its promoted C type.
fn promoted(
    params: &mut Vec<AbiParam>,
    arg: &ArgAbi,
    scalar: Scalar,
    layouts: &LayoutTable,
) -> Lowered<Passing> {
    let PassMode::Direct(extension) = arg.mode else {
        return Err(capability_for_generate_construct("c-variadic-call"));
    };
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    let to = scalar_type(scalar)?;
    params.push(extended(to, extension));
    let signed = matches!(layout.repr, Repr::Scalar(Scalar::Int { signed: true, .. }));
    Ok(Passing::Promoted { to, signed })
}

fn pair(params: &mut Vec<AbiParam>, layout: &Layout, ext: [Extension; 2]) -> Lowered<Passing> {
    ensure(matches!(layout.repr, Repr::ScalarPair(..)))?;
    let parts = pair_types(layout)?;
    params.push(extended(parts.first, ext[0]));
    params.push(extended(parts.second, ext[1]));
    Ok(Passing::Pair)
}

fn is_variadic_extra(record: &AbiRecord, variadic: Option<usize>) -> bool {
    record.variadic && variadic.is_some()
}

fn refusal_capability(variadic_extra: bool) -> Capability {
    if variadic_extra {
        capability_for_generate_construct("c-variadic-call")
    } else {
        capability_for_generate_construct("call")
    }
}

fn cast_value(
    params: &mut Vec<AbiParam>,
    pad: bool,
    cast: &CastTarget,
    variadic_extra: bool,
) -> Lowered<Passing> {
    if pad {
        return Err(refusal_capability(variadic_extra));
    }
    let plan = cast_plan(cast)?;
    params.extend(plan.regs.iter().map(|(_, _, ty)| AbiParam::new(*ty)));
    Ok(Passing::Cast(plan))
}

/// A by-value stack copy (`byval`), or a plain pointer to a caller copy.
fn indirect(
    params: &mut Vec<AbiParam>,
    layout: &Layout,
    stack_align: Option<u64>,
    unsized_meta: bool,
    variadic_extra: bool,
) -> Lowered<Passing> {
    if unsized_meta {
        return Err(refusal_capability(variadic_extra));
    }
    let param = match stack_align {
        None => AbiParam::new(types::I64),
        Some(align) => {
            if align > 8 {
                return Err(refusal_capability(variadic_extra));
            }
            let size = u32::try_from(layout.size.next_multiple_of(8))
                .map_err(|_| refusal_capability(variadic_extra))?;
            AbiParam::special(types::I64, ArgumentPurpose::StructArgument(size))
        }
    };
    params.push(param);
    Ok(Passing::Indirect)
}

fn cast_plan(cast: &CastTarget) -> Lowered<CastPlan> {
    let mut regs = Vec::new();
    let mut offset = 0u64;
    for reg in &cast.prefix {
        offset = offset.next_multiple_of(reg.size.max(1));
        regs.push((offset, reg.size, reg_type(*reg)?));
        offset += reg.size;
    }
    if cast.rest_size > 0 {
        let unit = cast.rest;
        let start = cast
            .rest_offset
            .unwrap_or_else(|| offset.next_multiple_of(unit.size.max(1)));
        let count = cast.rest_size.div_ceil(unit.size.max(1));
        regs.extend(rest_regs(start, count, unit, cast.rest_size)?);
    }
    let size = regs
        .iter()
        .map(|(offset, bytes, _)| offset + bytes)
        .max()
        .unwrap_or(0);
    Ok(CastPlan { regs, size })
}

fn rest_regs(start: u64, count: u64, unit: Reg, rest_size: u64) -> Lowered<Vec<(u64, u64, Type)>> {
    let ty = reg_type(unit)?;
    Ok((0..count)
        .map(|index| {
            (
                start + index * unit.size,
                rest_bytes(index, count, unit, rest_size),
                ty,
            )
        })
        .collect())
}

fn rest_bytes(index: u64, count: u64, unit: Reg, rest_size: u64) -> u64 {
    if index + 1 == count {
        (rest_size - index * unit.size).min(unit.size.max(1))
    } else {
        unit.size
    }
}

fn reg_type(reg: Reg) -> Lowered<Type> {
    match (reg.kind, reg.size) {
        (RegKind::Integer, 1) => Ok(types::I8),
        (RegKind::Integer, 2) => Ok(types::I16),
        (RegKind::Integer, 3 | 4) => Ok(types::I32),
        (RegKind::Integer, 5..=8) => Ok(types::I64),
        (RegKind::Float, 4) => Ok(types::F32),
        (RegKind::Float, 8) => Ok(types::F64),
        (RegKind::Vector, 16) => Ok(types::I8X16),
        _ => Err(capability_for_generate_construct("call")),
    }
}
