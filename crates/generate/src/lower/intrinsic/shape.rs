use cranelift_codegen::ir::{AtomicRmwOp, Type, types};
use instance::constant::{Allocation, ConstScalar, ConstValue, RelocTarget};
use instance::layout::{Layout, LayoutId, Repr, Scalar};
use instance::mir::Operand;

use super::super::{Lowered, Lowerer, scalar_value_type};
use super::atomic;

pub(super) fn memory_ordering_volatile(
    const_args: &[u128],
    accepted_orderings: &[u128],
) -> Option<bool> {
    match const_args {
        [ordering, volatile]
            if accepted_orderings.contains(ordering) && (*volatile == 0 || *volatile == 1) =>
        {
            Some(*volatile == 1)
        }
        _ => None,
    }
}

pub(super) fn scalar_width(scalar: Scalar) -> Option<u64> {
    match scalar {
        Scalar::Int {
            bits: bits @ 8..=64,
            ..
        } => Some(u64::from(bits) / 8),
        Scalar::Bool => Some(1),
        Scalar::Pointer => Some(u64::from(types::I64.bytes())),
        _ => None,
    }
}

pub(super) fn atomic_type(
    lowerer: &Lowerer<'_>,
    type_args: &[LayoutId],
) -> Lowered<(Type, LayoutId, u64)> {
    let [layout_id] = type_args else {
        return Err(atomic());
    };
    let layout = lowerer.layout_of(*layout_id)?;
    let Repr::Scalar(scalar) = layout.repr else {
        return Err(atomic());
    };
    let Some(width) = scalar_width(scalar) else {
        return Err(atomic());
    };
    if layout.size != width || layout.align != width {
        return Err(atomic());
    }
    scalar_value_type(scalar).map(|ty| (ty, *layout_id, width))
}

pub(super) fn pointer_rmw_type_layouts(
    lowerer: &Lowerer<'_>,
    result_layout: LayoutId,
    amount_layout: LayoutId,
    operation: AtomicRmwOp,
) -> Lowered<(Type, LayoutId, LayoutId, u64)> {
    if !matches!(
        operation,
        AtomicRmwOp::Add | AtomicRmwOp::Sub | AtomicRmwOp::And | AtomicRmwOp::Or | AtomicRmwOp::Xor
    ) {
        return Err(atomic());
    }
    let pointer = lowerer.layout_of(result_layout)?;
    if !matches!(pointer.repr, Repr::Scalar(Scalar::Pointer)) {
        return Err(atomic());
    }
    let Some(width) = scalar_width(Scalar::Pointer) else {
        return Err(atomic());
    };
    if pointer.size != width || pointer.align != width {
        return Err(atomic());
    }
    if !pointer_width_unsigned_integer(lowerer.layout_of(amount_layout)?, width) {
        return Err(atomic());
    }
    scalar_value_type(Scalar::Pointer).map(|ty| (ty, result_layout, amount_layout, width))
}

fn pointer_width_unsigned_integer(layout: &Layout, width: u64) -> bool {
    let Repr::Scalar(Scalar::Int {
        bits,
        signed: false,
    }) = layout.repr
    else {
        return false;
    };
    u64::from(bits) == width * 8 && layout.size == width && layout.align == width
}

const MAX_CONSTANT_ATOMIC_ALIGNMENT: u64 = 4096;

fn allocation_address_compatible(
    memory: &Allocation,
    addend: i64,
    width: u64,
    requires_mutable: bool,
) -> bool {
    let Ok(offset) = u64::try_from(addend) else {
        return false;
    };
    let length = u64::try_from(memory.bytes.len()).unwrap_or(u64::MAX);
    (!requires_mutable || memory.mutable)
        && memory.align <= MAX_CONSTANT_ATOMIC_ALIGNMENT
        && memory.align.is_power_of_two()
        && memory.align.is_multiple_of(width)
        && offset.is_multiple_of(width)
        && offset.checked_add(width).is_some_and(|end| end <= length)
}

pub(super) fn constant_address_compatible(
    lowerer: &Lowerer<'_>,
    operand: &Operand,
    width: u64,
    requires_mutable: bool,
) -> Lowered<bool> {
    let Operand::Constant(id) = operand else {
        return Ok(true);
    };
    let constant = lowerer.body.constant(*id).ok_or_else(atomic)?;
    let ConstValue::Scalar(ConstScalar::Pointer { target, addend }) = &constant.value else {
        return Ok(false);
    };
    let RelocTarget::Alloc(allocation) = target else {
        return Ok(false);
    };
    let memory = lowerer.body.allocation(*allocation).ok_or_else(atomic)?;
    Ok(allocation_address_compatible(
        memory,
        *addend,
        width,
        requires_mutable,
    ))
}
