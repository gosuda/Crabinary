//! Memory reconstruction and extraction for scalar `PassMode::Cast` values.

use cranelift_codegen::ir::Value;
use instance::mir::{Operand, Place};

use super::{Lowered, Lowerer, bulk, memory, place, temporary_memory_address, unsupported};
use crate::abi::CastPlan;

/// Copies an operand to aligned temporary memory and loads its ordered ABI pieces.
pub(super) fn operand_piece_values(
    lowerer: &mut Lowerer<'_>,
    plan: CastPlan,
    operand: &Operand,
) -> Lowered<Vec<Value>> {
    let layout = lowerer.layout_of(plan.layout)?;
    let scratch_size = layout.size.max(plan.physical_size());
    let scratch_align = layout.align.max(plan.piece_align());
    let addr = temporary_memory_address(lowerer, scratch_size, scratch_align)?;
    memory::copy_operand_to_addr(lowerer, addr, operand, plan.layout)?;
    load_piece_memory(lowerer, addr, plan)
}

/// Loads the ordered ABI pieces from value memory.
pub(super) fn load_piece_values(
    lowerer: &mut Lowerer<'_>,
    addr: Value,
    plan: CastPlan,
) -> Lowered<Vec<Value>> {
    let (layout_size, layout_align) = {
        let layout = lowerer.layout_of(plan.layout)?;
        (layout.size, layout.align)
    };
    if plan.physical_size() <= layout_size {
        return load_piece_memory(lowerer, addr, plan);
    }
    let scratch_size = layout_size.max(plan.physical_size());
    let scratch_align = layout_align.max(plan.piece_align());
    let scratch = temporary_memory_address(lowerer, scratch_size, scratch_align)?;
    bulk::copy_bytes(lowerer, addr, scratch, layout_size)?;
    load_piece_memory(lowerer, scratch, plan)
}

fn load_piece_memory(
    lowerer: &mut Lowerer<'_>,
    addr: Value,
    plan: CastPlan,
) -> Lowered<Vec<Value>> {
    let mut values = Vec::with_capacity(plan.piece_count());
    for piece in plan.pieces() {
        let piece_addr = place::add_const_offset(lowerer, addr, piece.offset)?;
        values.push(lowerer.load_mem(piece.ty, piece_addr, 0));
    }
    Ok(values)
}

/// Stores ordered ABI pieces into value memory.
pub(super) fn store_piece_values(
    lowerer: &mut Lowerer<'_>,
    addr: Value,
    plan: CastPlan,
    values: &[Value],
) -> Lowered<()> {
    if values.len() != plan.piece_count() {
        return Err(unsupported());
    }
    for (piece, value) in plan.pieces().zip(values) {
        if lowerer.type_of(*value) != piece.ty {
            return Err(unsupported());
        }
        let piece_addr = place::add_const_offset(lowerer, addr, piece.offset)?;
        lowerer.store_mem(*value, piece_addr, 0);
    }
    Ok(())
}

/// Stores ordered ABI pieces into a MIR memory place.
pub(super) fn store_piece_place(
    lowerer: &mut Lowerer<'_>,
    target: &Place,
    plan: CastPlan,
    values: &[Value],
) -> Lowered<()> {
    let addr = place::expect_memory_place(lowerer, target)?;
    let (layout_size, layout_align) = {
        let layout = lowerer.layout_of(plan.layout)?;
        (layout.size, layout.align)
    };
    if plan.physical_size() <= layout_size {
        return store_piece_values(lowerer, addr, plan, values);
    }
    let scratch_size = layout_size.max(plan.physical_size());
    let scratch_align = layout_align.max(plan.piece_align());
    let scratch = temporary_memory_address(lowerer, scratch_size, scratch_align)?;
    store_piece_values(lowerer, scratch, plan, values)?;
    bulk::copy_bytes(lowerer, scratch, addr, layout_size)
}
