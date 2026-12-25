//! Pre-pass determining which MIR locals require explicit Cranelift stack slots.

use cranelift_codegen::ir::types;
use instance::body::{Body, Code};
use instance::layout::{Fields, Layout, Repr, Scalar, Tail, Variants};
use instance::mir::{Block, LocalId, Operand, Place, ProjectionKind, Rvalue, StatementKind};
use instance::terminator::{Callee, TerminatorKind};

use super::{Lowered, scalar_value_type, unsupported};

/// Whether `layout` is a 16-byte wide pointer `(data_ptr, metadata)`.
pub(super) fn is_wide_pointer(layout: &Layout) -> Lowered<bool> {
    if layout.pointee.is_none() || layout.size != 16 {
        return Ok(false);
    }
    let Repr::ScalarPair(Scalar::Pointer, second) = layout.repr else {
        return Ok(false);
    };
    Ok(scalar_value_type(second)? == types::I64)
}

/// Marks each local that requires an explicit Cranelift stack slot.
pub(super) fn stack_locals(body: &Body, code: &Code) -> Lowered<Vec<bool>> {
    let mut flags = Vec::with_capacity(code.locals.len());
    for id in &code.locals {
        let layout = body.layouts.get(*id).ok_or_else(unsupported)?;
        flags.push(layout_needs_slot(layout));
    }
    for block in &code.blocks {
        mark_block_places(block, &mut flags)?;
    }
    Ok(flags)
}

fn is_plain_single(variants: &Variants) -> bool {
    match *variants {
        Variants::Single {
            index: 0,
            discriminant: 0,
        } => true,
        Variants::Empty | Variants::Single { .. } | Variants::Multiple { .. } => false,
    }
}

fn is_compound_repr(repr: &Repr) -> bool {
    match repr {
        Repr::Memory(Tail::Sized) | Repr::ScalarPair(_, _) => true,
        Repr::Scalar(_) | Repr::Memory(_) | Repr::Vector { .. } => false,
    }
}

fn layout_needs_slot(layout: &Layout) -> bool {
    if layout.size == 0 {
        return false;
    }
    let non_primitive_fields = !matches!(layout.fields, Fields::Primitive);
    is_compound_repr(&layout.repr) || non_primitive_fields || !is_plain_single(&layout.variants)
}

fn mark_local(flags: &mut [bool], local: LocalId) -> Lowered<()> {
    let index = usize::try_from(local.0).map_err(|_| unsupported())?;
    let slot = flags.get_mut(index).ok_or_else(unsupported)?;
    *slot = true;
    Ok(())
}

fn starts_with_deref(place: &Place) -> bool {
    place
        .projection
        .first()
        .is_some_and(|step| step.kind == ProjectionKind::Deref)
}

fn mark_place(place: &Place, force_base: bool, flags: &mut [bool]) -> Lowered<()> {
    if !starts_with_deref(place) && (force_base || !place.projection.is_empty()) {
        mark_local(flags, place.local)?;
    }
    Ok(())
}

fn mark_operand(operand: &Operand, flags: &mut [bool]) -> Lowered<()> {
    if let Operand::Copy(place) | Operand::Move(place) = operand {
        mark_place(place, false, flags)?;
    }
    Ok(())
}

fn mark_operands(operands: &[Operand], flags: &mut [bool]) -> Lowered<()> {
    for operand in operands {
        mark_operand(operand, flags)?;
    }
    Ok(())
}

fn mark_rvalue(value: &Rvalue, flags: &mut [bool]) -> Lowered<()> {
    match value {
        Rvalue::Use(op) | Rvalue::Repeat { value: op, .. } => mark_operand(op, flags),
        Rvalue::Cast { operand, .. } | Rvalue::Unary { operand, .. } => {
            mark_operand(operand, flags)
        }
        Rvalue::Binary { left, right, .. } => {
            mark_operand(left, flags)?;
            mark_operand(right, flags)
        }
        Rvalue::AddressOf(place) | Rvalue::Discriminant(place) => mark_place(place, true, flags),
        Rvalue::Aggregate { fields, .. } => mark_operands(fields, flags),
        Rvalue::ThreadLocalAddress(_) => Ok(()),
    }
}

fn mark_block_places(block: &Block, flags: &mut [bool]) -> Lowered<()> {
    for statement in &block.statements {
        mark_statement_places(&statement.kind, flags)?;
    }
    mark_terminator_places(&block.terminator.kind, flags)
}

fn mark_statement_places(kind: &StatementKind, flags: &mut [bool]) -> Lowered<()> {
    match kind {
        StatementKind::Assign { place, value } => {
            mark_place(place, false, flags)?;
            mark_rvalue(value, flags)
        }
        StatementKind::SetDiscriminant { place, .. } => mark_place(place, true, flags),
        StatementKind::Assume(op) => mark_operand(op, flags),
        StatementKind::CopyNonOverlapping {
            source,
            destination,
            count,
        } => {
            mark_operand(source, flags)?;
            mark_operand(destination, flags)?;
            mark_operand(count, flags)
        }
    }
}

fn mark_terminator_places(kind: &TerminatorKind, flags: &mut [bool]) -> Lowered<()> {
    match kind {
        TerminatorKind::Switch { value, .. } => mark_operand(value, flags),
        TerminatorKind::Call {
            callee,
            args,
            destination,
            ..
        } => {
            if let Callee::Indirect { pointer, .. } = callee {
                mark_operand(pointer, flags)?;
            }
            mark_operands(args, flags)?;
            mark_place(destination, false, flags)
        }
        TerminatorKind::Goto(_)
        | TerminatorKind::Return
        | TerminatorKind::Unreachable
        | TerminatorKind::Resume
        | TerminatorKind::Abort(_) => Ok(()),
    }
}
