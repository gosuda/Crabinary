use cranelift_codegen::ir::{AtomicRmwOp, InstBuilder, MemFlagsData, types};
use instance::layout::LayoutId;
use instance::mir::{BlockId, Operand, Place};
use instance::terminator::{
    ATOMIC_ORDERING_ACQ_REL, ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED,
    ATOMIC_ORDERING_RELEASE, ATOMIC_ORDERING_SEQ_CST,
};

use super::super::{Lowered, Lowerer, place};
use super::shape::atomic_type;
use super::{atomic, atomic_address_compatible};

const XCHG_ORDERINGS: [u128; 5] = [
    ATOMIC_ORDERING_RELAXED,
    ATOMIC_ORDERING_ACQUIRE,
    ATOMIC_ORDERING_RELEASE,
    ATOMIC_ORDERING_ACQ_REL,
    ATOMIC_ORDERING_SEQ_CST,
];

fn exact_xchg_shape(const_args: &[u128], args: &[Operand]) -> bool {
    matches!(const_args, [ordering] if XCHG_ORDERINGS.contains(ordering)) && args.len() == 2
}

fn xchg_shapes_compatible(
    lowerer: &Lowerer<'_>,
    type_layout: LayoutId,
    width: u64,
    args: &[Operand],
    destination: &Place,
) -> Lowered<bool> {
    if !atomic_address_compatible(lowerer, &args[0], type_layout, width, true)? {
        return Ok(false);
    }
    let value = lowerer.operand_layout(&args[1])?;
    let destination = lowerer.place_layout(destination)?;
    Ok(lowerer.body.layouts.compatible(type_layout, value)
        && lowerer.body.layouts.compatible(type_layout, destination))
}

pub(super) fn atomic_xchg(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    destination: &Place,
    target: Option<BlockId>,
) -> Lowered<()> {
    let target = target.ok_or_else(atomic)?;
    if !exact_xchg_shape(const_args, args) {
        return Err(atomic());
    }
    let (ty, type_layout, width) = atomic_type(lowerer, type_args)?;
    if !xchg_shapes_compatible(lowerer, type_layout, width, args, destination)? {
        return Err(atomic());
    }
    let address = lowerer.typed_operand(&args[0], types::I64)?;
    let value = lowerer.typed_operand(&args[1], ty)?;
    let old = lowerer.builder.ins().atomic_rmw(
        ty,
        MemFlagsData::new(),
        AtomicRmwOp::Xchg,
        address,
        value,
    );
    place::write_scalar_place(lowerer, destination, old)?;
    lowerer.goto(target)
}
