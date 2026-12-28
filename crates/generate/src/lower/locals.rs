//! Pre-pass and Cranelift storage declaration for MIR locals.

use cranelift_codegen::ir::types;
use cranelift_frontend::FunctionBuilder;
use instance::body::{Body, Code};
use instance::layout::{Fields, Layout, LayoutId, Repr, Scalar, Tail, Variants};
use instance::mir::{Block, LocalId, Operand, Place, ProjectionKind, Rvalue, StatementKind};
use instance::terminator::{Callee, TerminatorKind};

use super::{
    LocalStorage, Lowered, create_stack_slot, scalar_type, scalar_value_type, unsupported,
};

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

/// Declares Cranelift storage (SSA variable, stack slot, or zero-sized marker) for one local.
pub(super) fn declare_argument_local(
    builder: &mut FunctionBuilder<'_>,
    body: &Body,
    id: LayoutId,
    force_stack: bool,
    indirect: bool,
) -> Lowered<LocalStorage> {
    if indirect {
        return Ok(LocalStorage::ZeroSized);
    }
    declare_one_local(builder, body, id, force_stack)
}

fn checked_local_layout(body: &Body, id: LayoutId) -> Lowered<&Layout> {
    let layout = body.layouts.get(id).ok_or_else(unsupported)?;
    match layout.repr {
        Repr::Memory(Tail::Slice | Tail::TraitObject) => Err(unsupported()),
        Repr::Vector { .. } => {
            super::vector::check_layout(layout)?;
            Ok(layout)
        }
        Repr::Scalar(_) | Repr::ScalarPair(_, _) | Repr::Memory(Tail::Sized) => Ok(layout),
    }
}

fn declare_one_local(
    builder: &mut FunctionBuilder<'_>,
    body: &Body,
    id: LayoutId,
    force_stack: bool,
) -> Lowered<LocalStorage> {
    let layout = checked_local_layout(body, id)?;
    let scalar = scalar_type(layout)?;
    if !force_stack {
        if layout.size == 0 {
            return Ok(LocalStorage::ZeroSized);
        }
        if let Some(ty) = scalar {
            return Ok(LocalStorage::Var(builder.declare_var(ty)));
        }
    }
    declare_memory_local(builder, layout)
}

fn declare_memory_local(
    builder: &mut FunctionBuilder<'_>,
    layout: &Layout,
) -> Lowered<LocalStorage> {
    if layout.align <= 16 {
        let slot = create_stack_slot(builder, layout.size, layout.align)?;
        return Ok(LocalStorage::Slot(slot));
    }
    let padded_size = layout
        .size
        .checked_add(layout.align - 1)
        .ok_or_else(unsupported)?;
    let slot = create_stack_slot(builder, padded_size, 16)?;
    Ok(LocalStorage::AlignedSlot {
        slot,
        align: layout.align,
    })
}

/// Marks each local that requires an explicit Cranelift stack slot.
pub(super) fn stack_locals(body: &Body, code: &Code, flags: &mut Vec<bool>) -> Lowered<()> {
    flags.clear();
    flags.reserve(code.locals.len());
    for id in &code.locals {
        let layout = body.layouts.get(*id).ok_or_else(unsupported)?;
        flags.push(layout_needs_slot(layout));
    }
    for block in &code.blocks {
        mark_block_places(block, flags)?;
    }
    Ok(())
}

fn is_plain_single(variants: &Variants) -> bool {
    let Variants::Single {
        index,
        discriminant,
    } = *variants
    else {
        return false;
    };
    index == 0 && discriminant == 0
}

fn is_compound_repr(repr: &Repr) -> bool {
    matches!(
        repr,
        Repr::Memory(Tail::Sized) | Repr::ScalarPair(_, _) | Repr::Vector { .. }
    )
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
        Rvalue::Use(op)
        | Rvalue::Repeat { value: op, .. }
        | Rvalue::Cast { operand: op, .. }
        | Rvalue::Unary { operand: op, .. } => mark_operand(op, flags),
        Rvalue::Binary { left, right, .. }
        | Rvalue::WidePointer {
            data: left,
            metadata: right,
        } => {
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
            target: _,
            unwind: _,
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
