//! Byte-range copies, `CopyNonOverlapping` loops and `Rvalue::Repeat` array fills.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{Block, InstBuilder, Type, Value, types};
use cranelift_frontend::Variable;
use instance::layout::{Fields, LayoutId, Repr, Tail};
use instance::mir::Operand;

use super::{Lowered, Lowerer, create_stack_slot, memory, place, unsupported};

const UNROLLED_COPY_LIMIT: u64 = 32;
const UNROLLED_REPEAT_LIMIT: u64 = 16;

#[derive(Clone, Copy)]
struct CopyChunkLoop {
    index_var: Variable,
    source_addr: Value,
    dest_addr: Value,
    limit: Value,
    chunk_ty: Type,
    step_bytes: i64,
}

#[derive(Clone, Copy)]
struct RepeatSpec {
    elem_addr: Value,
    dest_addr: Value,
    elem_size: u64,
    stride: u64,
}

pub(super) fn chunk_width(remaining: usize) -> usize {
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

fn width_type(width: usize) -> Lowered<Type> {
    match width {
        8 => Ok(types::I64),
        4 => Ok(types::I32),
        2 => Ok(types::I16),
        1 => Ok(types::I8),
        _ => Err(unsupported()),
    }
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
        let val = lowerer.load_mem(ty, source_addr, offset);
        loaded.push((offset, val));
        cursor += u64::try_from(width).map_err(|_| unsupported())?;
    }
    for (offset, val) in loaded {
        lowerer.store_mem(val, dest_addr, offset);
    }
    Ok(())
}

fn pointee_element_size(lowerer: &Lowerer<'_>, ptr_operand: &Operand) -> Lowered<u64> {
    let src_id = lowerer.operand_layout(ptr_operand)?;
    let pointee_id = lowerer.layout_of(src_id)?.pointee.ok_or_else(unsupported)?;
    let pointee = lowerer.layout_of(pointee_id)?;
    match pointee.repr {
        Repr::Memory(Tail::Slice | Tail::TraitObject) => Err(unsupported()),
        Repr::Scalar(_)
        | Repr::ScalarPair(_, _)
        | Repr::Memory(Tail::Sized)
        | Repr::Vector { .. } => Ok(pointee.size),
    }
}

fn count_as_i64(lowerer: &mut Lowerer<'_>, count: &Operand) -> Lowered<Value> {
    let raw = lowerer.operand(count)?;
    let sign = lowerer.operand_signedness(count)?;
    lowerer.resize_int(raw, types::I64, sign)
}

fn scaled_byte_total(
    lowerer: &mut Lowerer<'_>,
    count_val: Value,
    elem_size: u64,
) -> Lowered<Value> {
    if elem_size == 1 {
        return Ok(count_val);
    }
    let scale = place::iconst_u64(lowerer, elem_size)?;
    Ok(lowerer.builder.ins().imul(count_val, scale))
}

/// Lowers `StatementKind::CopyNonOverlapping`.
pub(super) fn copy_non_overlapping(
    lowerer: &mut Lowerer<'_>,
    source: &Operand,
    destination: &Operand,
    count: &Operand,
) -> Lowered<()> {
    let elem_size = pointee_element_size(lowerer, source)?;
    let dest_size = pointee_element_size(lowerer, destination)?;
    if elem_size != dest_size {
        return Err(unsupported());
    }
    let source_addr = lowerer.typed_operand(source, types::I64)?;
    let dest_addr = lowerer.typed_operand(destination, types::I64)?;
    let count_val = count_as_i64(lowerer, count)?;
    if elem_size == 0 {
        return Ok(());
    }
    let total = scaled_byte_total(lowerer, count_val, elem_size)?;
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
    let word_loop = CopyChunkLoop {
        index_var,
        source_addr,
        dest_addr,
        limit: words_end,
        chunk_ty: types::I64,
        step_bytes: 8,
    };
    let byte_head = emit_chunk_loop(lowerer, word_loop)?;
    lowerer.builder.switch_to_block(byte_head);
    let byte_loop = CopyChunkLoop {
        limit: total,
        chunk_ty: types::I8,
        step_bytes: 1,
        ..word_loop
    };
    let done = emit_chunk_loop(lowerer, byte_loop)?;
    lowerer.builder.switch_to_block(done);
    Ok(())
}

fn emit_chunk_loop(lowerer: &mut Lowerer<'_>, spec: CopyChunkLoop) -> Lowered<Block> {
    let head = lowerer.builder.create_block();
    let body = lowerer.builder.create_block();
    let exit = lowerer.builder.create_block();
    lowerer.builder.ins().jump(head, &[]);
    lowerer.builder.switch_to_block(head);
    let idx = lowerer
        .builder
        .try_use_var(spec.index_var)
        .map_err(|_| unsupported())?;
    let more = lowerer
        .builder
        .ins()
        .icmp(IntCC::UnsignedLessThan, idx, spec.limit);
    lowerer.builder.ins().brif(more, body, &[], exit, &[]);
    lowerer.builder.switch_to_block(body);
    let src_ptr = lowerer.builder.ins().iadd(spec.source_addr, idx);
    let dst_ptr = lowerer.builder.ins().iadd(spec.dest_addr, idx);
    let val = lowerer.load_mem(spec.chunk_ty, src_ptr, 0);
    lowerer.store_mem(val, dst_ptr, 0);
    let step = lowerer.builder.ins().iconst(types::I64, spec.step_bytes);
    let next = lowerer.builder.ins().iadd(idx, step);
    lowerer
        .builder
        .try_def_var(spec.index_var, next)
        .map_err(|_| unsupported())?;
    lowerer.builder.ins().jump(head, &[]);
    Ok(exit)
}

fn array_element_info(
    lowerer: &Lowerer<'_>,
    dest_id: LayoutId,
) -> Lowered<(LayoutId, u64, u64, u64)> {
    let dest_layout = lowerer.layout_of(dest_id)?;
    let Fields::Array {
        element,
        stride,
        count: _,
    } = dest_layout.fields
    else {
        return Err(unsupported());
    };
    let elem_layout = lowerer.layout_of(element)?;
    Ok((element, elem_layout.size, elem_layout.align, stride))
}

/// Lowers `Rvalue::Repeat { value, count }` into `dest_addr`.
pub(super) fn lower_repeat(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    dest_id: LayoutId,
    value: &Operand,
    count: u64,
) -> Lowered<()> {
    let (element, elem_size, elem_align, stride) = array_element_info(lowerer, dest_id)?;
    if count == 0 || elem_size == 0 {
        return Ok(());
    }
    let elem_slot = create_stack_slot(&mut lowerer.builder, elem_size, elem_align)?;
    let elem_addr = lowerer.stack_slot_addr(elem_slot);
    memory::copy_operand_to_addr(lowerer, elem_addr, value, element)?;
    let spec = RepeatSpec {
        elem_addr,
        dest_addr,
        elem_size,
        stride,
    };
    if count <= UNROLLED_REPEAT_LIMIT {
        return unrolled_repeat(lowerer, spec, count);
    }
    looped_repeat(lowerer, spec, count)
}

fn unrolled_repeat(lowerer: &mut Lowerer<'_>, spec: RepeatSpec, count: u64) -> Lowered<()> {
    for index in 0..count {
        let offset = index.checked_mul(spec.stride).ok_or_else(unsupported)?;
        let slot_addr = place::add_const_offset(lowerer, spec.dest_addr, offset)?;
        copy_bytes(lowerer, spec.elem_addr, slot_addr, spec.elem_size)?;
    }
    Ok(())
}

fn looped_repeat(lowerer: &mut Lowerer<'_>, spec: RepeatSpec, count: u64) -> Lowered<()> {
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
    let slot_addr = place::add_scaled_offset(lowerer, spec.dest_addr, idx, spec.stride)?;
    copy_bytes(lowerer, spec.elem_addr, slot_addr, spec.elem_size)?;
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
