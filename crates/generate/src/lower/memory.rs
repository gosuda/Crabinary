//! Assignment statements, address-of lowering, transmutes and constant memory writes.

use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Type, Value, types};
use instance::constant::{AllocId, Allocation, ConstId, ConstScalar, ConstValue};
use instance::layout::{LayoutId, Repr, Scalar, Tail};
use instance::mir::{BinaryOp, CastKind, Operand, Place, Rvalue};
use receipt::capability::capability_for_generate_construct;

use super::aggregate::AggregateSpec;
use super::locals::is_wide_pointer;
use super::value::to_i64;
use super::{
    Lowered, Lowerer, aggregate, bulk, create_stack_slot, discriminant, place, scalar_type,
    scalar_value_type, unsupported,
};

const INDIRECT_CONST_LIMIT: u64 = 64;

fn is_unsupported_dest(repr: &Repr) -> bool {
    matches!(
        repr,
        Repr::Vector { .. } | Repr::Memory(Tail::Slice | Tail::TraitObject)
    )
}

fn is_overflow_op(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::AddWithOverflow | BinaryOp::SubWithOverflow | BinaryOp::MulWithOverflow
    )
}

/// Lowers `StatementKind::Assign`.
pub(super) fn assign_statement(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    value: &Rvalue,
) -> Lowered<()> {
    let dest_id = lowerer.place_layout(dest)?;
    let dest_layout = lowerer.layout_of(dest_id)?;
    if is_unsupported_dest(&dest_layout.repr) {
        return Err(unsupported());
    }
    let dest_scalar = scalar_type(dest_layout)?;
    if matches!(value, Rvalue::ThreadLocalAddress(_)) {
        return Err(capability_for_generate_construct("thread-local"));
    }
    if dest_layout.size == 0 {
        return Ok(());
    }
    assign_non_empty(lowerer, dest, dest_id, dest_scalar.is_some(), value)
}

fn assign_non_empty(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    is_scalar_dest: bool,
    rvalue: &Rvalue,
) -> Lowered<()> {
    match rvalue {
        Rvalue::Use(operand) if !is_scalar_dest => {
            let dst_addr = place::expect_memory_place(lowerer, dest)?;
            copy_operand_to_addr(lowerer, dst_addr, operand, dest_id)
        }
        Rvalue::AddressOf(target) => lower_address_of(lowerer, dest, dest_id, target),
        Rvalue::Aggregate {
            variant,
            union_field,
            fields,
        } => {
            let spec = AggregateSpec {
                variant: *variant,
                union_field: *union_field,
            };
            aggregate::lower_aggregate(lowerer, dest, dest_id, spec, fields)
        }
        Rvalue::Discriminant(target) => {
            let discr = discriminant::read_discriminant(lowerer, target, dest_id)?;
            place::write_scalar_place(lowerer, dest, discr)
        }
        _ => assign_other_rvalue(lowerer, dest, dest_id, rvalue),
    }
}

fn assign_other_rvalue(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    rvalue: &Rvalue,
) -> Lowered<()> {
    match rvalue {
        Rvalue::Repeat { value, count } => {
            let dst_addr = place::expect_memory_place(lowerer, dest)?;
            bulk::lower_repeat(lowerer, dst_addr, dest_id, value, *count)
        }
        Rvalue::Cast {
            kind,
            operand,
            layout,
        } if *kind == CastKind::Transmute => transmute_assign(lowerer, dest, operand, *layout),
        Rvalue::Binary { op, left, right } if is_overflow_op(*op) => {
            let dst_addr = place::expect_memory_place(lowerer, dest)?;
            lowerer.overflow_binary(dst_addr, dest_id, *op, left, right)
        }
        _ => {
            let result = lowerer.rvalue(rvalue)?;
            place::write_scalar_place(lowerer, dest, result)
        }
    }
}

fn lower_address_of(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    target: &Place,
) -> Lowered<()> {
    let state = place::place_addr_state(lowerer, target)?;
    let dest_layout = lowerer.layout_of(dest_id)?;
    if scalar_type(dest_layout)? == Some(types::I64) {
        return place::write_scalar_place(lowerer, dest, state.addr);
    }
    if is_wide_pointer(dest_layout)? {
        return store_wide_pointer(lowerer, dest, state.addr, state.meta);
    }
    Err(unsupported())
}

fn store_wide_pointer(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    addr: Value,
    meta: Option<Value>,
) -> Lowered<()> {
    let meta_val = meta.ok_or_else(unsupported)?;
    let dst_addr = place::expect_memory_place(lowerer, dest)?;
    lowerer.store_mem(addr, dst_addr, 0);
    lowerer.store_mem(meta_val, dst_addr, 8);
    Ok(())
}

fn transmute_assign(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    operand: &Operand,
    target_id: LayoutId,
) -> Lowered<()> {
    let src_id = lowerer.operand_layout(operand)?;
    let src_layout = lowerer.layout_of(src_id)?;
    let dst_layout = lowerer.layout_of(target_id)?;
    if src_layout.size != dst_layout.size {
        return Err(unsupported());
    }
    let size = dst_layout.size;
    let align = src_layout.align.max(dst_layout.align);
    let src_ty = scalar_type(src_layout)?;
    let dst_ty = scalar_type(dst_layout)?;
    if let (Some(from_ty), Some(to_ty)) = (src_ty, dst_ty) {
        return bitcast_scalar_assign(lowerer, dest, operand, from_ty, to_ty);
    }
    transmute_via_slot(lowerer, dest, operand, src_id, (size, align), dst_ty)
}

fn bitcast_scalar_assign(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    operand: &Operand,
    from_ty: Type,
    to_ty: Type,
) -> Lowered<()> {
    let value = lowerer.typed_operand(operand, from_ty)?;
    let flags = MemFlagsData::new();
    let cast = if from_ty == to_ty {
        value
    } else {
        lowerer.builder.ins().bitcast(to_ty, flags, value)
    };
    place::write_scalar_place(lowerer, dest, cast)
}

fn transmute_via_slot(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    operand: &Operand,
    src_id: LayoutId,
    slot_spec: (u64, u64),
    dst_ty: Option<Type>,
) -> Lowered<()> {
    let (size, align) = slot_spec;
    let slot = create_stack_slot(&mut lowerer.builder, size, align)?;
    let slot_addr = lowerer.stack_slot_addr(slot);
    copy_operand_to_addr(lowerer, slot_addr, operand, src_id)?;
    if let Some(to_ty) = dst_ty {
        let loaded = lowerer.load_mem(to_ty, slot_addr, 0);
        return place::write_scalar_place(lowerer, dest, loaded);
    }
    let dst_addr = place::expect_memory_place(lowerer, dest)?;
    bulk::copy_bytes(lowerer, slot_addr, dst_addr, size)
}

/// Evaluates `operand` of `layout_id` and writes its bytes to `dest_addr`.
pub(super) fn copy_operand_to_addr(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    operand: &Operand,
    layout_id: LayoutId,
) -> Lowered<()> {
    let layout = lowerer.layout_of(layout_id)?;
    let size = layout.size;
    if size == 0 {
        return Ok(());
    }
    if let Some(ty) = scalar_type(layout)? {
        let value = lowerer.typed_operand(operand, ty)?;
        lowerer.store_mem(value, dest_addr, 0);
        return Ok(());
    }
    match operand {
        Operand::Copy(src) | Operand::Move(src) => {
            let source_addr = place::expect_memory_place(lowerer, src)?;
            bulk::copy_bytes(lowerer, source_addr, dest_addr, size)
        }
        Operand::Constant(id) => write_constant_to_addr(lowerer, dest_addr, *id, layout_id),
    }
}

/// The byte offset of the second scalar of a pair in memory.
pub(super) fn pair_second_offset(first: Type, second: Type) -> u64 {
    let first_bytes = u64::from(first.bytes());
    let second_bytes = u64::from(second.bytes());
    first_bytes.div_ceil(second_bytes) * second_bytes
}

fn pair_offset_i32(first: Type, second: Type) -> Lowered<i32> {
    i32::try_from(pair_second_offset(first, second)).map_err(|_| unsupported())
}

/// Reads the two scalar-register words of a pair operand.
pub(super) fn read_pair_operand(
    lowerer: &mut Lowerer<'_>,
    operand: &Operand,
    types: (Type, Type),
) -> Lowered<(Value, Value)> {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => read_pair_place(lowerer, place, types),
        Operand::Constant(id) => read_pair_constant(lowerer, *id, types),
    }
}

fn read_pair_place(
    lowerer: &mut Lowerer<'_>,
    place: &Place,
    types: (Type, Type),
) -> Lowered<(Value, Value)> {
    let addr = place::expect_memory_place(lowerer, place)?;
    let first = lowerer.load_mem(types.0, addr, 0);
    let second_offset = pair_offset_i32(types.0, types.1)?;
    let second = lowerer.load_mem(types.1, addr, second_offset);
    Ok((first, second))
}

fn read_pair_constant(
    lowerer: &mut Lowerer<'_>,
    id: ConstId,
    types: (Type, Type),
) -> Lowered<(Value, Value)> {
    let constant = lowerer.body.constant(id).ok_or_else(unsupported)?;
    let ConstValue::Pair(first, second) = &constant.value else {
        return Err(capability_for_generate_construct("scalar-constant"));
    };
    let first = lowerer.const_scalar_value(first, types.0)?;
    let second = lowerer.const_scalar_value(second, types.1)?;
    Ok((first, second))
}

/// Writes the two scalar-register words of a pair to a MIR place.
pub(super) fn write_pair_place(
    lowerer: &mut Lowerer<'_>,
    place: &Place,
    values: (Value, Value),
    types: (Type, Type),
) -> Lowered<()> {
    if lowerer.type_of(values.0) != types.0 || lowerer.type_of(values.1) != types.1 {
        return Err(unsupported());
    }
    let addr = place::expect_memory_place(lowerer, place)?;
    lowerer.store_mem(values.0, addr, 0);
    let second_offset = pair_offset_i32(types.0, types.1)?;
    lowerer.store_mem(values.1, addr, second_offset);
    Ok(())
}

fn write_constant_to_addr(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    id: ConstId,
    layout_id: LayoutId,
) -> Lowered<()> {
    let layout = lowerer.layout_of(layout_id)?;
    let size = layout.size;
    let repr = layout.repr.clone();
    let constant = lowerer.body.constant(id).ok_or_else(unsupported)?;
    let value = constant.value.clone();
    match value {
        ConstValue::ZeroSized => Ok(()),
        ConstValue::Pair(first, second) => {
            write_pair_constant(lowerer, dest_addr, &repr, (&first, &second))
        }
        ConstValue::Indirect { alloc, offset } => {
            write_indirect_constant(lowerer, dest_addr, alloc, offset, size)
        }
        ConstValue::Scalar(_) | ConstValue::Unresolved { .. } => {
            Err(capability_for_generate_construct("scalar-constant"))
        }
    }
}

fn write_pair_constant(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    repr: &Repr,
    scalars: (&ConstScalar, &ConstScalar),
) -> Lowered<()> {
    let Repr::ScalarPair(s0, s1) = repr else {
        return Err(unsupported());
    };
    let (ty0, ty1) = pair_types(*s0, *s1)?;
    let v0 = lowerer.const_scalar_value(scalars.0, ty0)?;
    let v1 = lowerer.const_scalar_value(scalars.1, ty1)?;
    let second_addr = place::add_const_offset(lowerer, dest_addr, pair_second_offset(ty0, ty1))?;
    lowerer.store_mem(v0, dest_addr, 0);
    lowerer.store_mem(v1, second_addr, 0);
    Ok(())
}

fn pair_types(first: Scalar, second: Scalar) -> Lowered<(Type, Type)> {
    Ok((scalar_value_type(first)?, scalar_value_type(second)?))
}

fn write_indirect_constant(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    alloc: AllocId,
    offset: u64,
    size: u64,
) -> Lowered<()> {
    if size > INDIRECT_CONST_LIMIT {
        return Err(capability_for_generate_construct("scalar-constant"));
    }
    let memory = lowerer.body.allocation(alloc).ok_or_else(unsupported)?;
    let slice = slice_allocation_bytes(memory, offset, size)?.to_vec();
    store_constant_slice(lowerer, dest_addr, &slice)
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
    let start_idx = usize::try_from(offset).map_err(|_| unsupported())?;
    let end_idx = usize::try_from(end).map_err(|_| unsupported())?;
    memory
        .bytes
        .get(start_idx..end_idx)
        .ok_or_else(|| capability_for_generate_construct("scalar-constant"))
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
