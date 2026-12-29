use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::constant::{
    AllocId, Allocation, ConstId, ConstScalar, ConstValue, RelocTarget, Relocation,
};
use receipt::capability::capability_for_generate_construct;

use super::super::value::to_i64;
use super::super::{Lowered, Lowerer, bulk, unsupported};
use super::pair_second_offset;

const INLINE_INDIRECT_CONST_LIMIT: u64 = 64;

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

pub(in crate::lower) fn read_scalar_constant(
    lowerer: &mut Lowerer<'_>,
    alloc: AllocId,
    offset: u64,
    ty: Type,
) -> Lowered<Value> {
    let memory = lowerer.body.allocation(alloc).ok_or_else(unsupported)?;
    read_allocation_scalar(lowerer, memory, offset, ty)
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
    if let Some(relocation) = exact_relocation_scalar(memory, offset, end, width)? {
        if ty != types::I64 {
            return Err(capability_for_generate_construct("scalar-constant"));
        }
        let pointer = ConstScalar::Pointer {
            target: relocation.target,
            addend: relocation.addend,
        };
        return lowerer.const_scalar_value(&pointer, ty);
    }
    let start = usize::try_from(offset).map_err(|_| unsupported())?;
    let finish = usize::try_from(end).map_err(|_| unsupported())?;
    let bytes = memory
        .bytes
        .get(start..finish)
        .ok_or_else(|| capability_for_generate_construct("scalar-constant"))?;
    let mut bits = 0u128;
    for (index, byte) in bytes.iter().enumerate() {
        bits |= u128::from(*byte) << (index * 8);
    }
    lowerer.const_scalar_value(&ConstScalar::Int(bits), ty)
}

fn exact_relocation_scalar(
    memory: &Allocation,
    offset: u64,
    end: u64,
    width: u64,
) -> Lowered<Option<Relocation>> {
    let mut overlapping = memory.relocations.iter().copied().filter(|relocation| {
        relocation.offset < end && offset < relocation.offset.saturating_add(8)
    });
    let Some(first) = overlapping.next() else {
        return Ok(None);
    };
    if width == 8 && first.offset == offset && overlapping.next().is_none() {
        return Ok(Some(first));
    }
    Err(capability_for_generate_construct("scalar-constant"))
}

pub(in crate::lower) fn write_indirect_constant(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    alloc: AllocId,
    offset: u64,
    size: u64,
) -> Lowered<()> {
    let memory = lowerer.body.allocation(alloc).ok_or_else(unsupported)?;
    if copied_slice_has_relocation(memory, offset, size)? {
        return copy_constant_allocation(lowerer, dest_addr, alloc, offset, size);
    }
    let emittable = !memory.mutable && memory.relocations.is_empty();
    let slice = slice_allocation_bytes(memory, offset, size)?;
    if size > INLINE_INDIRECT_CONST_LIMIT && emittable {
        return copy_constant_allocation(lowerer, dest_addr, alloc, offset, size);
    }
    store_constant_slice(lowerer, dest_addr, slice)
}

fn copied_slice_has_relocation(memory: &Allocation, offset: u64, size: u64) -> Lowered<bool> {
    let end = offset.checked_add(size).ok_or_else(unsupported)?;
    let mut overlapping = memory.relocations.iter().filter(|relocation| {
        relocation.offset < end && offset < relocation.offset.saturating_add(8)
    });
    let Some(first) = overlapping.next() else {
        return Ok(false);
    };
    if memory.mutable {
        return Err(capability_for_generate_construct("scalar-constant"));
    }
    let contained = |relocation: &Relocation| {
        relocation
            .offset
            .checked_add(8)
            .is_some_and(|relocation_end| offset <= relocation.offset && relocation_end <= end)
    };
    if !contained(first) || overlapping.any(|relocation| !contained(relocation)) {
        return Err(capability_for_generate_construct("scalar-constant"));
    }
    allocation_slice(memory, offset, end)?;
    Ok(true)
}

fn allocation_slice(memory: &Allocation, offset: u64, end: u64) -> Lowered<&[u8]> {
    let start_idx = usize::try_from(offset).map_err(|_| unsupported())?;
    let end_idx = usize::try_from(end).map_err(|_| unsupported())?;
    memory
        .bytes
        .get(start_idx..end_idx)
        .ok_or_else(|| capability_for_generate_construct("scalar-constant"))
}

fn copy_constant_allocation(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    alloc: AllocId,
    offset: u64,
    size: u64,
) -> Lowered<()> {
    let addend = i64::try_from(offset).map_err(|_| unsupported())?;
    let pointer = ConstScalar::Pointer {
        target: RelocTarget::Alloc(alloc),
        addend,
    };
    let source_addr = lowerer.const_scalar_value(&pointer, types::I64)?;
    bulk::copy_bytes(lowerer, source_addr, dest_addr, size)
}

fn slice_allocation_bytes(memory: &Allocation, offset: u64, size: u64) -> Lowered<&[u8]> {
    let end = offset.checked_add(size).ok_or_else(unsupported)?;
    let has_reloc = memory
        .relocations
        .iter()
        .any(|rel| rel.offset < end && offset < rel.offset.saturating_add(8));
    if has_reloc {
        return Err(capability_for_generate_construct("scalar-constant"));
    }
    allocation_slice(memory, offset, end)
}

fn store_constant_slice(lowerer: &mut Lowerer<'_>, dest_addr: Value, bytes: &[u8]) -> Lowered<()> {
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let width = bulk::chunk_width(bytes.len() - cursor);
        let (ty, bits) = chunk_value(&bytes[cursor..cursor + width])?;
        let imm = to_i64(bits)?;
        let val = lowerer.builder.ins().iconst(ty, imm);
        let offset = i32::try_from(cursor).map_err(|_| unsupported())?;
        lowerer.store_mem(val, dest_addr, offset);
        cursor += width;
    }
    Ok(())
}

fn chunk_value(chunk: &[u8]) -> Lowered<(Type, u128)> {
    Ok(match *chunk {
        [b0] => (types::I8, u128::from(b0)),
        [b0, b1] => (types::I16, u128::from(u16::from_le_bytes([b0, b1]))),
        [b0, b1, b2, b3] => (types::I32, u128::from(u32::from_le_bytes([b0, b1, b2, b3]))),
        [b0, b1, b2, b3, b4, b5, b6, b7] => {
            let word = u64::from_le_bytes([b0, b1, b2, b3, b4, b5, b6, b7]);
            (types::I64, u128::from(word))
        }
        _ => return Err(unsupported()),
    })
}
