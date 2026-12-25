//! Assignment statements, memory copies, array repeats and non-overlapping bulk copies.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlags, Type, Value, types};
use instance::constant::{AllocId, ConstId, ConstValue};
use instance::layout::{Fields, LayoutId, Repr, Tail};
use instance::mir::{BinaryOp, CastKind, Operand, Place, Rvalue};
use receipt::capability::capability_for_generate_construct;

use super::value::to_i64;
use super::{
    Lowered, Lowerer, aggregate, create_stack_slot, place, scalar_type, scalar_value_type,
    unsupported,
};

const UNROLLED_COPY_LIMIT: u64 = 32;
const INDIRECT_CONST_LIMIT: u64 = 64;
const UNROLLED_REPEAT_LIMIT: u64 = 16;

/// Lowers `StatementKind::Assign`.
pub(super) fn assign_statement(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    value: &Rvalue,
) -> Lowered<()> {
    let dest_id = lowerer.code.place_layout(dest).ok_or_else(unsupported)?;
    let dest_layout = lowerer.layout_of(dest_id)?;
    if matches!(
        dest_layout.repr,
        Repr::Vector { .. } | Repr::Memory(Tail::Slice | Tail::TraitObject)
    ) {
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
    value: &Rvalue,
) -> Lowered<()> {
    match value {
        Rvalue::Use(operand) if !is_scalar_dest => {
            let dst_addr = place::expect_memory_place(lowerer, dest)?;
            copy_operand_to_addr(lowerer, dst_addr, operand, dest_id)
        }
        Rvalue::Repeat {
            value: elem,
            count,
        } => {
            let dst_addr = place::expect_memory_place(lowerer, dest)?;
            lower_repeat(lowerer, dst_addr, dest_id, elem, *count)
        }
        Rvalue::AddressOf(target) => lower_address_of(lowerer, dest, dest_id, target),
        Rvalue::Aggregate {
            variant,
            union_field,
            fields,
        } => aggregate::lower_aggregate(lowerer, dest, dest_id, *variant, *union_field, fields),
        Rvalue::Discriminant(target) => {
            let discr = aggregate::read_discriminant(lowerer, target, dest_id)?;
            place::write_scalar_place(lowerer, dest, discr)
        }
        Rvalue::Cast {
            kind: CastKind::Transmute,
            operand,
            layout,
        } => transmute_assign(lowerer, dest, operand, *layout),
        Rvalue::Binary {
            op:
                op @ (BinaryOp::AddWithOverflow
                | BinaryOp::SubWithOverflow
                | BinaryOp::MulWithOverflow),
            left,
            right,
        } => {
            let dst_addr = place::expect_memory_place(lowerer, dest)?;
            lowerer.overflow_binary(dst_addr, dest_id, *op, left, right)
        }
        _ => {
            let result = lowerer.rvalue(value)?;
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
    if place::is_wide_pointer(dest_layout)? {
        let meta = state.meta.ok_or_else(unsupported)?;
        let dst_addr = place::expect_memory_place(lowerer, dest)?;
        lowerer
            .builder
            .ins()
            .store(MemFlags::new(), state.addr, dst_addr, 0);
        lowerer
            .builder
            .ins()
            .store(MemFlags::new(), meta, dst_addr, 8);
        return Ok(());
    }
    Err(unsupported())
}

fn transmute_assign(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    operand: &Operand,
    target_id: LayoutId,
) -> Lowered<()> {
    let src_id = lowerer
        .code
        .operand_layout(lowerer.body, operand)
        .ok_or_else(unsupported)?;
    let src_layout = lowerer.layout_of(src_id)?;
    let dst_layout = lowerer.layout_of(target_id)?;
    if src_layout.size != dst_layout.size {
        return Err(unsupported());
    }
    let src_ty = scalar_type(src_layout)?;
    let dst_ty = scalar_type(dst_layout)?;
    if let (Some(from_ty), Some(to_ty)) = (src_ty, dst_ty) {
        let value = lowerer.typed_operand(operand, from_ty)?;
        let cast = if from_ty == to_ty {
            value
        } else {
            lowerer.builder.ins().bitcast(to_ty, MemFlags::new(), value)
        };
        return place::write_scalar_place(lowerer, dest, cast);
    }
    let align = src_layout.align.max(dst_layout.align);
    let slot = create_stack_slot(&mut lowerer.builder, dst_layout.size, align)?;
    let temp_addr = lowerer.builder.ins().stack_addr(types::I64, slot, 0);
    copy_operand_to_addr(lowerer, temp_addr, operand, src_id)?;
    if let Some(to_ty) = dst_ty {
        let loaded = lowerer
            .builder
            .ins()
            .load(to_ty, MemFlags::new(), temp_addr, 0);
        return place::write_scalar_place(lowerer, dest, loaded);
    }
    let dst_addr = place::expect_memory_place(lowerer, dest)?;
    copy_bytes(lowerer, temp_addr, dst_addr, dst_layout.size)
}

/// Evaluates `operand` of `layout_id` and writes its bytes to `dest_addr`.
pub(super) fn copy_operand_to_addr(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    operand: &Operand,
    layout_id: LayoutId,
) -> Lowered<()> {
    let layout = lowerer.layout_of(layout_id)?;
    if layout.size == 0 {
        return Ok(());
    }
    if let Some(ty) = scalar_type(layout)? {
        let value = lowerer.typed_operand(operand, ty)?;
        lowerer
            .builder
            .ins()
            .store(MemFlags::new(), value, dest_addr, 0);
        return Ok(());
    }
    match operand {
        Operand::Copy(src) | Operand::Move(src) => {
            let source_addr = place::expect_memory_place(lowerer, src)?;
            copy_bytes(lowerer, source_addr, dest_addr, layout.size)
        }
        Operand::Constant(id) => write_constant_to_addr(lowerer, dest_addr, *id, layout_id),
    }
}

fn pair_second_offset(first: Type, second: Type) -> u64 {
    let first_bytes = u64::from(first.bytes());
    let second_bytes = u64::from(second.bytes());
    first_bytes.div_ceil(second_bytes) * second_bytes
}

fn write_constant_to_addr(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    id: ConstId,
    layout_id: LayoutId,
) -> Lowered<()> {
    let layout = lowerer.layout_of(layout_id)?;
    let constant = lowerer.body.constant(id).ok_or_else(unsupported)?;
    match &constant.value {
        ConstValue::ZeroSized => Ok(()),
        ConstValue::Pair(first, second) => {
            let Repr::ScalarPair(s0, s1) = layout.repr else {
                return Err(unsupported());
            };
            let ty0 = scalar_value_type(s0)?;
            let ty1 = scalar_value_type(s1)?;
            let v0 = lowerer.const_scalar_value(first, ty0)?;
            let v1 = lowerer.const_scalar_value(second, ty1)?;
            let second_addr =
                place::add_const_offset(lowerer, dest_addr, pair_second_offset(ty0, ty1))?;
            lowerer
                .builder
                .ins()
                .store(MemFlags::new(), v0, dest_addr, 0);
            lowerer
                .builder
                .ins()
                .store(MemFlags::new(), v1, second_addr, 0);
            Ok(())
        }
        ConstValue::Indirect { alloc, offset } => {
            write_indirect_constant(lowerer, dest_addr, *alloc, *offset, layout.size)
        }
        ConstValue::Scalar(_) | ConstValue::Unresolved { .. } => {
            Err(capability_for_generate_construct("scalar-constant"))
        }
    }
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
    let slice = memory
        .bytes
        .get(start_idx..end_idx)
        .ok_or_else(|| capability_for_generate_construct("scalar-constant"))?;
    store_constant_slice(lowerer, dest_addr, slice)
}

fn store_constant_slice(lowerer: &mut Lowerer<'_>, dest_addr: Value, bytes: &[u8]) -> Lowered<()> {
    let mut cursor = 0usize;
    while cursor < bytes.len() {
        let remaining = bytes.len() - cursor;
        let width = chunk_width(remaining);
        let chunk = &bytes[cursor..cursor + width];
        let (ty, bits) = chunk_value(chunk)?;
        let imm = to_i64(bits)?;
        let val = lowerer.builder.ins().iconst(ty, imm);
        let offset = i32::try_from(cursor).map_err(|_| unsupported())?;
        lowerer
            .builder
            .ins()
            .store(MemFlags::new(), val, dest_addr, offset);
        cursor += width;
    }
    Ok(())
}

fn chunk_width(remaining: usize) -> usize {
    if remaining >= 8 {
        8
    } else if remaining >= 4 {
        4
    } else if remaining >= 2 {
        2
    } else {
        1
    }
}

fn chunk_value(chunk: &[u8]) -> Lowered<(Type, u128)> {
    Ok(match chunk {
        [b0] => (types::I8, u128::from(*b0)),
        [b0, b1] => (types::I16, u128::from(u16::from_le_bytes([*b0, *b1]))),
        [b0, b1, b2, b3] => (
            types::I32,
            u128::from(u32::from_le_bytes([*b0, *b1, *b2, *b3])),
        ),
        [b0, b1, b2, b3, b4, b5, b6, b7] => (
            types::I64,
            u128::from(u64::from_le_bytes([*b0, *b1, *b2, *b3, *b4, *b5, *b6, *b7])),
        ),
        _ => return Err(unsupported()),
    })
}

/// Copies `size` bytes from `source_addr` to `dest_addr`.
pub(super) fn copy_bytes(
    lowerer: &mut Lowerer<'_>,
    source_addr: Value,
    dest_addr: Value,
    size: u64,
) -> Lowered<()> {
    if size == 0 {
        return Ok(());
    }
    if size <= UNROLLED_COPY_LIMIT {
        return unrolled_copy(lowerer, source_addr, dest_addr, size);
    }
    let total = place::iconst_u64(lowerer, size)?;
    emit_copy_loop(lowerer, source_addr, dest_addr, total)
}

fn unrolled_copy(
    lowerer: &mut Lowerer<'_>,
    source_addr: Value,
    dest_addr: Value,
    size: u64,
) -> Lowered<()> {
    let mut loaded = Vec::new();
    let mut cursor = 0u64;
    while cursor < size {
        let remaining = usize::try_from(size - cursor).map_err(|_| unsupported())?;
        let width = chunk_width(remaining);
        let ty = width_type(width)?;
        let offset = i32::try_from(cursor).map_err(|_| unsupported())?;
        let val = lowerer
            .builder
            .ins()
            .load(ty, MemFlags::new(), source_addr, offset);
        loaded.push((offset, val));
        cursor += u64::try_from(width).map_err(|_| unsupported())?;
    }
    for (offset, val) in loaded {
        lowerer
            .builder
            .ins()
            .store(MemFlags::new(), val, dest_addr, offset);
    }
    Ok(())
}

fn width_type(width: usize) -> Lowered<Type> {
    match width {
        8 => Ok(types::I64),
        4 => Ok(types::I32),
        2 => Ok(types::I16),
        1 => Ok(types::I8),
        _ => Err(unsupported()),
    }
}

/// Lowers `StatementKind::CopyNonOverlapping`.
pub(super) fn copy_non_overlapping(
    lowerer: &mut Lowerer<'_>,
    source: &Operand,
    destination: &Operand,
    count: &Operand,
) -> Lowered<()> {
    let src_id = lowerer
        .code
        .operand_layout(lowerer.body, source)
        .ok_or_else(unsupported)?;
    let pointee_id = lowerer.layout_of(src_id)?.pointee.ok_or_else(unsupported)?;
    let elem_size = lowerer.layout_of(pointee_id)?.size;
    let source_addr = lowerer.typed_operand(source, types::I64)?;
    let dest_addr = lowerer.typed_operand(destination, types::I64)?;
    let count_raw = lowerer.operand(count)?;
    let count_sign = lowerer.operand_signedness(count)?;
    let count_val = lowerer.resize_int(count_raw, types::I64, count_sign)?;
    if elem_size == 0 {
        return Ok(());
    }
    let total = if elem_size == 1 {
        count_val
    } else {
        let scale = place::iconst_u64(lowerer, elem_size)?;
        lowerer.builder.ins().imul(count_val, scale)
    };
    emit_copy_loop(lowerer, source_addr, dest_addr, total)
}

fn emit_copy_loop(
    lowerer: &mut Lowerer<'_>,
    source_addr: Value,
    dest_addr: Value,
    total: Value,
) -> Lowered<()> {
    let index_var = lowerer.builder.declare_var(types::I64);
    let zero = lowerer.builder.ins().iconst(types::I64, 0);
    lowerer
        .builder
        .try_def_var(index_var, zero)
        .map_err(|_| unsupported())?;
    let mask = lowerer.builder.ins().iconst(types::I64, -8);
    let words_end = lowerer.builder.ins().band(total, mask);
    let byte_head = emit_chunk_loop(
        lowerer,
        index_var,
        source_addr,
        dest_addr,
        words_end,
        types::I64,
        8,
    )?;
    lowerer.builder.switch_to_block(byte_head);
    let done = emit_chunk_loop(
        lowerer,
        index_var,
        source_addr,
        dest_addr,
        total,
        types::I8,
        1,
    )?;
    lowerer.builder.switch_to_block(done);
    Ok(())
}

fn emit_chunk_loop(
    lowerer: &mut Lowerer<'_>,
    index_var: cranelift_frontend::Variable,
    source_addr: Value,
    dest_addr: Value,
    limit: Value,
    chunk_ty: Type,
    step_bytes: i64,
) -> Lowered<cranelift_codegen::ir::Block> {
    let head = lowerer.builder.create_block();
    let body = lowerer.builder.create_block();
    let exit = lowerer.builder.create_block();
    lowerer.builder.ins().jump(head, &[]);
    lowerer.builder.switch_to_block(head);
    let idx = lowerer
        .builder
        .try_use_var(index_var)
        .map_err(|_| unsupported())?;
    let more = lowerer
        .builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, idx, limit);
    lowerer.builder.ins().brif(more, body, &[], exit, &[]);
    lowerer.builder.switch_to_block(body);
    let src_ptr = lowerer.builder.ins().iadd(source_addr, idx);
    let dst_ptr = lowerer.builder.ins().iadd(dest_addr, idx);
    let val = lowerer
        .builder
        .ins()
        .load(chunk_ty, MemFlags::new(), src_ptr, 0);
    lowerer.builder.ins().store(MemFlags::new(), val, dst_ptr, 0);
    let step = lowerer.builder.ins().iconst(types::I64, step_bytes);
    let next = lowerer.builder.ins().iadd(idx, step);
    lowerer
        .builder
        .try_def_var(index_var, next)
        .map_err(|_| unsupported())?;
    lowerer.builder.ins().jump(head, &[]);
    Ok(exit)
}

fn lower_repeat(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    dest_id: LayoutId,
    value: &Operand,
    count: u64,
) -> Lowered<()> {
    let dest_layout = lowerer.layout_of(dest_id)?;
    let Fields::Array {
        element, stride, ..
    } = dest_layout.fields
    else {
        return Err(unsupported());
    };
    let elem_layout = lowerer.layout_of(element)?;
    if count == 0 || elem_layout.size == 0 {
        return Ok(());
    }
    let elem_slot = create_stack_slot(&mut lowerer.builder, elem_layout.size, elem_layout.align)?;
    let elem_addr = lowerer.builder.ins().stack_addr(types::I64, elem_slot, 0);
    copy_operand_to_addr(lowerer, elem_addr, value, element)?;
    if count <= UNROLLED_REPEAT_LIMIT {
        return unrolled_repeat(lowerer, elem_addr, dest_addr, elem_layout.size, stride, count);
    }
    looped_repeat(lowerer, elem_addr, dest_addr, elem_layout.size, stride, count)
}

fn unrolled_repeat(
    lowerer: &mut Lowerer<'_>,
    elem_addr: Value,
    dest_addr: Value,
    elem_size: u64,
    stride: u64,
    count: u64,
) -> Lowered<()> {
    for index in 0..count {
        let offset = index.checked_mul(stride).ok_or_else(unsupported)?;
        let slot_addr = place::add_const_offset(lowerer, dest_addr, offset)?;
        copy_bytes(lowerer, elem_addr, slot_addr, elem_size)?;
    }
    Ok(())
}

fn looped_repeat(
    lowerer: &mut Lowerer<'_>,
    elem_addr: Value,
    dest_addr: Value,
    elem_size: u64,
    stride: u64,
    count: u64,
) -> Lowered<()> {
    let index_var = lowerer.builder.declare_var(types::I64);
    let zero = lowerer.builder.ins().iconst(types::I64, 0);
    lowerer
        .builder
        .try_def_var(index_var, zero)
        .map_err(|_| unsupported())?;
    let limit = place::iconst_u64(lowerer, count)?;
    let head = lowerer.builder.create_block();
    let body = lowerer.builder.create_block();
    let exit = lowerer.builder.create_block();
    lowerer.builder.ins().jump(head, &[]);
    lowerer.builder.switch_to_block(head);
    let idx = lowerer
        .builder
        .try_use_var(index_var)
        .map_err(|_| unsupported())?;
    let more = lowerer
        .builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, idx, limit);
    lowerer.builder.ins().brif(more, body, &[], exit, &[]);
    lowerer.builder.switch_to_block(body);
    let slot_addr = place::add_scaled_offset(lowerer, dest_addr, idx, stride)?;
    copy_bytes(lowerer, elem_addr, slot_addr, elem_size)?;
    let one = lowerer.builder.ins().iconst(types::I64, 1);
    let next = lowerer.builder.ins().iadd(idx, one);
    lowerer
        .builder
        .try_def_var(index_var, next)
        .map_err(|_| unsupported())?;
    lowerer.builder.ins().jump(head, &[]);
    lowerer.builder.switch_to_block(exit);
    Ok(())
}
