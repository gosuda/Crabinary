use cranelift_codegen::ir::{Type, Value};
use instance::constant::{AllocId, Allocation, ConstId, ConstScalar, ConstValue};
use receipt::capability::capability_for_generate_construct;

use super::super::{Lowered, Lowerer, unsupported};
use super::pair_second_offset;

pub(super) fn read_pair_constant(
    lowerer: &mut Lowerer<'_>,
    id: ConstId,
    types: (Type, Type),
) -> Lowered<(Value, Value)> {
    let constant = lowerer.body.constant(id).ok_or_else(unsupported)?;
    match &constant.value {
        ConstValue::Pair(first, second) => {
            let first = lowerer.const_scalar_value(first, types.0)?;
            let second = lowerer.const_scalar_value(second, types.1)?;
            Ok((first, second))
        }
        ConstValue::Indirect { alloc, offset } => {
            read_indirect_pair_constant(lowerer, *alloc, *offset, types)
        }
        ConstValue::ZeroSized | ConstValue::Scalar(_) | ConstValue::Unresolved { .. } => {
            Err(capability_for_generate_construct("scalar-constant"))
        }
    }
}

fn read_indirect_pair_constant(
    lowerer: &mut Lowerer<'_>,
    alloc: AllocId,
    offset: u64,
    types: (Type, Type),
) -> Lowered<(Value, Value)> {
    let memory = lowerer.body.allocation(alloc).ok_or_else(unsupported)?;
    let first = read_allocation_scalar(lowerer, memory, offset, types.0)?;
    let second_relative = pair_second_offset(types.0, types.1);
    let second_offset = offset
        .checked_add(second_relative)
        .ok_or_else(unsupported)?;
    let second = read_allocation_scalar(lowerer, memory, second_offset, types.1)?;
    Ok((first, second))
}

fn read_allocation_scalar(
    lowerer: &mut Lowerer<'_>,
    memory: &Allocation,
    offset: u64,
    ty: Type,
) -> Lowered<Value> {
    let width = u64::from(ty.bytes());
    let end = offset.checked_add(width).ok_or_else(unsupported)?;
    let relocation =
        memory.relocations.iter().copied().find(|relocation| {
            relocation.offset < end && offset < relocation.offset.saturating_add(8)
        });
    if relocation.is_some() {
        return Err(capability_for_generate_construct("scalar-constant"));
    }
    let start = usize::try_from(offset).map_err(|_| unsupported())?;
    let finish = usize::try_from(end).map_err(|_| unsupported())?;
    let bytes = memory
        .bytes
        .get(start..finish)
        .ok_or_else(|| capability_for_generate_construct("scalar-constant"))?
        .to_vec();
    let mut bits = 0u128;
    for (index, byte) in bytes.iter().enumerate() {
        bits |= u128::from(*byte) << (index * 8);
    }
    lowerer.const_scalar_value(&ConstScalar::Int(bits), ty)
}
