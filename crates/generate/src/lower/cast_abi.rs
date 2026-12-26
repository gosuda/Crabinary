//! Memory reconstruction and extraction for scalar `PassMode::Cast` values.

use cranelift_codegen::ir::Value;
use instance::mir::{Operand, Place};

use super::{Lowered, Lowerer, memory, place, temporary_memory_address, unsupported};
use crate::abi::CastPlan;

/// Copies an operand to aligned temporary memory and loads its ordered ABI pieces.
pub(super) fn operand_piece_values(
    lowerer: &mut Lowerer<'_>,
    plan: CastPlan,
    operand: &Operand,
) -> Lowered<Vec<Value>> {
    let layout = lowerer.layout_of(plan.layout)?;
    let addr = temporary_memory_address(lowerer, layout.size, layout.align)?;
    memory::copy_operand_to_addr(lowerer, addr, operand, plan.layout)?;
    load_piece_values(lowerer, addr, plan)
}

/// Loads the ordered ABI pieces from value memory.
pub(super) fn load_piece_values(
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
    store_piece_values(lowerer, addr, plan, values)
}
