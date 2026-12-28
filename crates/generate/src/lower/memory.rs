//! Assignment statements, address-of lowering, transmutes and constant memory writes.

use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Type, Value, types};
use instance::constant::{ConstId, ConstScalar, ConstValue};
use instance::layout::{LayoutId, Repr, Scalar, Tail};
use instance::mir::{BinaryOp, CastKind, Operand, Place, Rvalue};
use receipt::capability::capability_for_generate_construct;

use super::aggregate::AggregateSpec;
use super::locals::is_wide_pointer;
use super::{
    Lowered, Lowerer, aggregate, bulk, discriminant, place, scalar_type, scalar_value_type,
    temporary_memory_address, unsupported,
};

pub(super) mod constant;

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
    if matches!(
        dest_layout.repr,
        Repr::Memory(Tail::Slice | Tail::TraitObject)
    ) {
        return Err(unsupported());
    }
    let dest_scalar = scalar_type(dest_layout)?;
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
        Rvalue::WidePointer { data, metadata } => {
            aggregate::lower_pointer(lowerer, dest, dest_id, data, metadata)
        }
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
        } => assign_cast(lowerer, dest, *kind, operand, *layout),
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

fn assign_cast(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    kind: CastKind,
    operand: &Operand,
    layout: LayoutId,
) -> Lowered<()> {
    if kind == CastKind::Transmute {
        return transmute_assign(lowerer, dest, operand, layout);
    }
    if kind == CastKind::PtrToPtr && is_wide_pointer(lowerer.layout_of(layout)?)? {
        return cast_wide_pointer(lowerer, dest, operand);
    }
    let value = lowerer.cast(kind, operand, layout)?;
    place::write_scalar_place(lowerer, dest, value)
}

fn cast_wide_pointer(lowerer: &mut Lowerer<'_>, dest: &Place, operand: &Operand) -> Lowered<()> {
    let source = lowerer.operand_layout(operand)?;
    if !is_wide_pointer(lowerer.layout_of(source)?)? {
        return Err(unsupported());
    }
    let pair = read_pair_operand(lowerer, operand, (types::I64, types::I64))?;
    write_pair_place(lowerer, dest, pair, (types::I64, types::I64))
}

pub(super) fn transmute_assign(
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
    let slot_addr = temporary_memory_address(lowerer, size, align)?;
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
    if matches!(layout.repr, Repr::Vector { .. }) {
        return super::vector::copy_operand(lowerer, dest_addr, layout, operand);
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
        Operand::Constant(id) => constant::read_pair_constant(lowerer, *id, types),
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
    let constant = lowerer.body.constant(id).ok_or_else(unsupported)?;
    match &constant.value {
        ConstValue::Indirect { alloc, offset } => {
            constant::write_indirect_constant(lowerer, dest_addr, *alloc, *offset, size)
        }
        ConstValue::ZeroSized => Ok(()),
        ConstValue::Pair(first, second) => {
            write_pair_constant(lowerer, dest_addr, &layout.repr, (first, second))
        }
        ConstValue::Scalar(scalar) if matches!(layout.repr, Repr::Memory(Tail::Sized)) => {
            write_memory_scalar(lowerer, dest_addr, size, scalar)
        }
        ConstValue::Scalar(_) | ConstValue::Unresolved { .. } => {
            Err(capability_for_generate_construct("scalar-constant"))
        }
    }
}

fn write_memory_scalar(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    size: u64,
    scalar: &ConstScalar,
) -> Lowered<()> {
    let ty = u16::try_from(size)
        .ok()
        .and_then(|size| size.checked_mul(8))
        .and_then(Type::int)
        .ok_or_else(unsupported)?;
    let value = lowerer.const_scalar_value(scalar, ty)?;
    lowerer.store_mem(value, dest_addr, 0);
    Ok(())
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
