use cranelift_codegen::ir::{AtomicRmwOp, InstBuilder, MemFlagsData, Type, types};
use instance::layout::{LayoutId, Repr, Scalar};
use instance::mir::{BlockId, Operand, Place};
use instance::terminator::{
    ATOMIC_ORDERING_ACQ_REL, ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED,
    ATOMIC_ORDERING_RELEASE, ATOMIC_ORDERING_SEQ_CST,
};

use super::super::{Lowered, Lowerer, place, scalar_value_type};
use super::shape::{pointer_rmw_type_layouts, scalar_width};
use super::{atomic, atomic_address_compatible};

const INTEGER_RMW_OPERATIONS: [(&str, AtomicRmwOp); 10] = [
    ("atomic_xadd", AtomicRmwOp::Add),
    ("atomic_xsub", AtomicRmwOp::Sub),
    ("atomic_and", AtomicRmwOp::And),
    ("atomic_or", AtomicRmwOp::Or),
    ("atomic_xor", AtomicRmwOp::Xor),
    ("atomic_nand", AtomicRmwOp::Nand),
    ("atomic_umax", AtomicRmwOp::Umax),
    ("atomic_umin", AtomicRmwOp::Umin),
    ("atomic_max", AtomicRmwOp::Smax),
    ("atomic_min", AtomicRmwOp::Smin),
];

pub(super) fn integer_rmw_operation(name: &str) -> Option<AtomicRmwOp> {
    INTEGER_RMW_OPERATIONS
        .iter()
        .find_map(|(intrinsic, operation)| (*intrinsic == name).then_some(*operation))
}

fn exact_binary_rmw_shape(
    const_args: &[u128],
    args: &[Operand],
    accepted_orderings: &[u128],
) -> bool {
    matches!(const_args, [ordering] if accepted_orderings.contains(ordering)) && args.len() == 2
}

fn integer_rmw_accepted_orderings(operation: AtomicRmwOp) -> &'static [u128] {
    if matches!(
        operation,
        AtomicRmwOp::Add
            | AtomicRmwOp::Sub
            | AtomicRmwOp::And
            | AtomicRmwOp::Or
            | AtomicRmwOp::Xor
            | AtomicRmwOp::Nand
            | AtomicRmwOp::Umax
            | AtomicRmwOp::Umin
            | AtomicRmwOp::Smax
            | AtomicRmwOp::Smin
    ) {
        &[
            ATOMIC_ORDERING_RELAXED,
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_RELEASE,
            ATOMIC_ORDERING_ACQ_REL,
            ATOMIC_ORDERING_SEQ_CST,
        ]
    } else {
        &[ATOMIC_ORDERING_SEQ_CST]
    }
}

fn integer_rmw_type_layouts(
    lowerer: &Lowerer<'_>,
    type_args: &[LayoutId],
    operation: AtomicRmwOp,
) -> Lowered<(Type, LayoutId, LayoutId, u64)> {
    let [result_layout, amount_layout] = type_args else {
        return Err(atomic());
    };
    if !lowerer
        .body
        .layouts
        .compatible(*result_layout, *amount_layout)
    {
        return pointer_rmw_type_layouts(lowerer, *result_layout, *amount_layout, operation);
    }
    let layout = lowerer.layout_of(*result_layout)?;
    let Repr::Scalar(
        scalar @ Scalar::Int {
            bits: 8..=64,
            signed,
        },
    ) = layout.repr
    else {
        return Err(atomic());
    };
    let Some(width) = scalar_width(scalar) else {
        return Err(atomic());
    };
    if layout.size != width || layout.align != width {
        return Err(atomic());
    }
    if matches!(operation, AtomicRmwOp::Umin | AtomicRmwOp::Umax) && signed {
        return Err(atomic());
    }
    if matches!(operation, AtomicRmwOp::Smin | AtomicRmwOp::Smax) && !signed {
        return Err(atomic());
    }
    scalar_value_type(scalar).map(|ty| (ty, *result_layout, *amount_layout, width))
}

fn integer_rmw_shapes_compatible(
    lowerer: &Lowerer<'_>,
    type_layout: LayoutId,
    amount_layout: LayoutId,
    width: u64,
    args: &[Operand],
    destination: &Place,
) -> Lowered<bool> {
    if !atomic_address_compatible(lowerer, &args[0], type_layout, width, true)? {
        return Ok(false);
    }
    let value = lowerer.operand_layout(&args[1])?;
    let destination = lowerer.place_layout(destination)?;
    Ok(lowerer.body.layouts.compatible(amount_layout, value)
        && lowerer.body.layouts.compatible(type_layout, destination))
}

pub(super) fn atomic_integer_rmw(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    destination: &Place,
    target: Option<BlockId>,
    operation: AtomicRmwOp,
) -> Lowered<()> {
    let target = target.ok_or_else(atomic)?;
    if !exact_binary_rmw_shape(const_args, args, integer_rmw_accepted_orderings(operation)) {
        return Err(atomic());
    }
    let (ty, type_layout, amount_layout, width) =
        integer_rmw_type_layouts(lowerer, type_args, operation)?;
    if !integer_rmw_shapes_compatible(
        lowerer,
        type_layout,
        amount_layout,
        width,
        args,
        destination,
    )? {
        return Err(atomic());
    }
    let address = lowerer.typed_operand(&args[0], types::I64)?;
    let value = lowerer.typed_operand(&args[1], ty)?;
    let old = lowerer
        .builder
        .ins()
        .atomic_rmw(ty, MemFlagsData::new(), operation, address, value);
    place::write_scalar_place(lowerer, destination, old)?;
    lowerer.goto(target)
}
