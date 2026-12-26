//! Call ABI records lowered to Cranelift signatures (S1 task 14).

use cranelift_codegen::ir::{AbiParam, ArgumentPurpose, Signature, Type, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind};
use instance::layout::{Layout, LayoutTable, Repr};
use receipt::capability::capability_for_generate_construct;

use crate::lower::{Lowered, ensure, pair_types, register_type, unsupported};

/// The registers of a cast value with their byte offsets in the value.
#[derive(Clone, PartialEq, Eq)]
pub(crate) struct CastPlan {
    pub(crate) regs: Vec<(u64, Type)>,
    pub(crate) size: u64,
}

/// How one record value maps to Cranelift values.
#[derive(Clone, PartialEq, Eq)]
pub(crate) enum Passing {
    Ignore,
    Direct,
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
}

/// Lowers one ABI record. An indirect return is the first parameter.
pub(crate) fn lower(record: &AbiRecord, layouts: &LayoutTable) -> Lowered<CallSignature> {
    let mut signature = Signature::new(call_conv(record.convention)?);
    let indirect_return = matches!(record.ret.mode, PassMode::Indirect { .. });
    if indirect_return {
        let param = AbiParam::special(types::I64, ArgumentPurpose::StructReturn);
        signature.params.push(param);
    }
    let args = record
        .args
        .iter()
        .map(|arg| value(&mut signature.params, arg, layouts))
        .collect::<Lowered<Vec<_>>>()?;
    let ret = if indirect_return {
        Passing::Indirect
    } else {
        value(&mut signature.returns, &record.ret, layouts)?
    };
    check_variadic(record, layouts)?;
    Ok(CallSignature {
        signature,
        args,
        ret,
        can_unwind: record.can_unwind,
    })
}

/// Cranelift sets no vector register count for a variadic callee, so only
/// integer variadic arguments have a lowering.
fn check_variadic(record: &AbiRecord, layouts: &LayoutTable) -> Lowered<()> {
    if !record.variadic {
        return Ok(());
    }
    let fixed = usize::try_from(record.fixed_count).map_err(|_| unsupported())?;
    let mut params = Vec::new();
    for arg in record.args.iter().skip(fixed) {
        value(&mut params, arg, layouts)?;
    }
    if params.iter().all(|param| param.value_type.is_int()) {
        Ok(())
    } else {
        Err(capability_for_generate_construct("c-variadic-call"))
    }
}

fn call_conv(convention: Convention) -> Lowered<CallConv> {
    match convention {
        Convention::Rust | Convention::C | Convention::Cold | Convention::SysV64 => {
            Ok(CallConv::SystemV)
        }
        Convention::PreserveNone | Convention::Win64 => Err(unsupported()),
    }
}

/// Appends the parameters of one record value.
fn value(params: &mut Vec<AbiParam>, arg: &ArgAbi, layouts: &LayoutTable) -> Lowered<Passing> {
    let layout = layouts.get(arg.layout).ok_or_else(unsupported)?;
    match &arg.mode {
        PassMode::Ignore => Ok(Passing::Ignore),
        PassMode::Direct(extension) => direct(params, layout, *extension),
        PassMode::Pair(first, second) => pair(params, layout, [*first, *second]),
        PassMode::Cast { pad_i32, cast } => cast_value(params, *pad_i32, cast),
        PassMode::Indirect {
            stack_align,
            unsized_meta,
        } => indirect(params, layout, *stack_align, *unsized_meta),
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

fn pair(params: &mut Vec<AbiParam>, layout: &Layout, ext: [Extension; 2]) -> Lowered<Passing> {
    ensure(matches!(layout.repr, Repr::ScalarPair(..)))?;
    let parts = pair_types(layout)?;
    params.push(extended(parts.first, ext[0]));
    params.push(extended(parts.second, ext[1]));
    Ok(Passing::Pair)
}

fn cast_value(params: &mut Vec<AbiParam>, pad: bool, cast: &CastTarget) -> Lowered<Passing> {
    ensure(!pad)?;
    let plan = cast_plan(cast)?;
    params.extend(plan.regs.iter().map(|(_, ty)| AbiParam::new(*ty)));
    Ok(Passing::Cast(plan))
}

/// A by-value stack copy (`byval`), or a plain pointer to a caller copy.
fn indirect(
    params: &mut Vec<AbiParam>,
    layout: &Layout,
    stack_align: Option<u64>,
    unsized_meta: bool,
) -> Lowered<Passing> {
    ensure(!unsized_meta)?;
    let param = match stack_align {
        None => AbiParam::new(types::I64),
        Some(align) => {
            ensure(align <= 8)?;
            let size = u32::try_from(layout.size.next_multiple_of(8)).map_err(|_| unsupported())?;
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
        regs.push((offset, reg_type(*reg)?));
        offset += reg.size;
    }
    if cast.rest_size > 0 {
        let unit = cast.rest;
        let ty = reg_type(unit)?;
        let start = cast
            .rest_offset
            .unwrap_or_else(|| offset.next_multiple_of(unit.size.max(1)));
        let count = cast.rest_size.div_ceil(unit.size.max(1));
        regs.extend((0..count).map(|index| (start + index * unit.size, ty)));
    }
    let size = regs
        .iter()
        .map(|(offset, ty)| offset + u64::from(ty.bytes()))
        .max()
        .unwrap_or(0);
    Ok(CastPlan { regs, size })
}

fn reg_type(reg: Reg) -> Lowered<Type> {
    match (reg.kind, reg.size) {
        (RegKind::Integer, 1) => Ok(types::I8),
        (RegKind::Integer, 2) => Ok(types::I16),
        (RegKind::Integer, 4) => Ok(types::I32),
        (RegKind::Integer, 8) => Ok(types::I64),
        (RegKind::Float, 4) => Ok(types::F32),
        (RegKind::Float, 8) => Ok(types::F64),
        (RegKind::Vector, 16) => Ok(types::I8X16),
        _ => Err(unsupported()),
    }
}
