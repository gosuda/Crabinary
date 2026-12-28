//! Exact bounded intrinsic lowerings.

use cranelift_codegen::ir::{AtomicRmwOp, InstBuilder, MemFlagsData, Type, types};
use instance::layout::{LayoutId, Repr, Scalar};
use instance::mir::{BlockId, Operand, Place};
use instance::terminator::{
    ATOMIC_ORDERING_ACQ_REL, ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED,
    ATOMIC_ORDERING_RELEASE, ATOMIC_ORDERING_SEQ_CST, Callee, UnwindAction,
};
use receipt::capability::{Capability, capability_for_generate_construct};

use super::terminator::CallSite;

mod cas;
mod shape;
mod xchg;
use super::{Lowered, Lowerer, place, scalar_value_type, unsupported};
use shape::{atomic_type, constant_address_compatible, pointer_rmw_type_layouts, scalar_width};

fn atomic() -> Capability {
    capability_for_generate_construct("atomic")
}

pub(super) fn call(
    lowerer: &mut Lowerer<'_>,
    callee: &Callee,
    unwind: UnwindAction,
    site: &CallSite<'_>,
) -> Lowered<()> {
    let Callee::Intrinsic {
        name,
        type_args,
        const_args,
    } = callee
    else {
        return Err(unsupported());
    };
    if name.starts_with("simd_") || name.starts_with("llvm.x86.") {
        return super::vector::call(lowerer, name, site);
    }
    if !name.starts_with("atomic_") {
        return super::builtins::call(lowerer, callee, unwind, site);
    }
    if unwind != UnwindAction::Unreachable {
        return Err(capability_for_generate_construct("unwind"));
    }
    emit_atomic(lowerer, name, type_args, const_args, site)
}

fn emit_atomic(
    lowerer: &mut Lowerer<'_>,
    name: &str,
    type_args: &[LayoutId],
    const_args: &[u128],
    site: &CallSite<'_>,
) -> Lowered<()> {
    if let Some(operation) = integer_rmw_operation(name) {
        return atomic_integer_rmw(
            lowerer,
            type_args,
            const_args,
            site.args,
            site.destination,
            site.target,
            operation,
        );
    }
    match name {
        "atomic_load" => atomic_load(
            lowerer,
            type_args,
            const_args,
            site.args,
            site.destination,
            site.target,
        ),
        "atomic_store" => atomic_store(lowerer, type_args, const_args, site.args, site.target),
        "atomic_fence" => atomic_fence(
            lowerer,
            type_args,
            const_args,
            site.args,
            site.destination,
            site.target,
        ),
        "atomic_xchg" => xchg::atomic_xchg(
            lowerer,
            type_args,
            const_args,
            site.args,
            site.destination,
            site.target,
        ),
        "atomic_cxchg" | "atomic_cxchgweak" => cas::atomic_cxchg(
            lowerer,
            type_args,
            const_args,
            site.args,
            site.destination,
            site.target,
        ),
        _ => Err(atomic()),
    }
}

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

fn integer_rmw_operation(name: &str) -> Option<AtomicRmwOp> {
    INTEGER_RMW_OPERATIONS
        .iter()
        .find_map(|(intrinsic, operation)| (*intrinsic == name).then_some(*operation))
}

fn exact_memory_ordering(const_args: &[u128], accepted_orderings: &[u128]) -> bool {
    matches!(const_args, [ordering, 0] if accepted_orderings.contains(ordering))
}

fn valid_fence_ordering(const_args: &[u128]) -> bool {
    matches!(
        const_args,
        [ordering]
            if [
                ATOMIC_ORDERING_ACQUIRE,
                ATOMIC_ORDERING_RELEASE,
                ATOMIC_ORDERING_ACQ_REL,
                ATOMIC_ORDERING_SEQ_CST,
            ]
            .contains(ordering)
    )
}

fn exact_seqcst_cas(const_args: &[u128]) -> bool {
    const_args == [ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST]
}

fn atomic_address_compatible(
    lowerer: &Lowerer<'_>,
    operand: &Operand,
    type_layout: LayoutId,
    width: u64,
    requires_mutable: bool,
) -> Lowered<bool> {
    let unprojected = match operand {
        Operand::Copy(place) | Operand::Move(place) => place.projection.is_empty(),
        Operand::Constant(_) => true,
    };
    if !unprojected {
        return Ok(false);
    }
    let layout = lowerer.layout_of(lowerer.operand_layout(operand)?)?;
    let pointer_width = u64::from(types::I64.bytes());
    if !matches!(layout.repr, Repr::Scalar(Scalar::Pointer))
        || layout.size != pointer_width
        || layout.align != pointer_width
    {
        return Ok(false);
    }
    if !layout
        .pointee
        .is_some_and(|pointee| lowerer.body.layouts.compatible(pointee, type_layout))
    {
        return Ok(false);
    }
    constant_address_compatible(lowerer, operand, width, requires_mutable)
}

fn atomic_address_value(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    accepted_orderings: &[u128],
    args: &[Operand],
    value_count: usize,
    requires_mutable: bool,
) -> Lowered<(Type, LayoutId, cranelift_codegen::ir::Value)> {
    if !exact_memory_ordering(const_args, accepted_orderings) || args.len() != value_count {
        return Err(atomic());
    }
    let (ty, type_layout, width) = atomic_type(lowerer, type_args)?;
    if !atomic_address_compatible(lowerer, &args[0], type_layout, width, requires_mutable)? {
        return Err(atomic());
    }
    let address = lowerer.typed_operand(&args[0], types::I64)?;
    Ok((ty, type_layout, address))
}

fn atomic_load(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    destination: &Place,
    target: Option<BlockId>,
) -> Lowered<()> {
    let target = target.ok_or_else(atomic)?;
    let (ty, type_layout, address) = atomic_address_value(
        lowerer,
        type_args,
        const_args,
        &[
            ATOMIC_ORDERING_RELAXED,
            ATOMIC_ORDERING_ACQUIRE,
            ATOMIC_ORDERING_SEQ_CST,
        ],
        args,
        1,
        false,
    )?;
    if !lowerer
        .body
        .layouts
        .compatible(type_layout, lowerer.place_layout(destination)?)
    {
        return Err(atomic());
    }
    let value = lowerer
        .builder
        .ins()
        .atomic_load(ty, MemFlagsData::new(), address);
    place::write_scalar_place(lowerer, destination, value)?;
    lowerer.goto(target)
}

fn atomic_fence(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    destination: &Place,
    target: Option<BlockId>,
) -> Lowered<()> {
    let target = target.ok_or_else(atomic)?;
    if !type_args.is_empty() || !valid_fence_ordering(const_args) || !args.is_empty() {
        return Err(atomic());
    }
    if lowerer.layout_of(lowerer.place_layout(destination)?)?.size != 0 {
        return Err(atomic());
    }
    lowerer.builder.ins().fence();
    lowerer.goto(target)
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

fn atomic_integer_rmw(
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

fn atomic_store(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    target: Option<BlockId>,
) -> Lowered<()> {
    let target = target.ok_or_else(atomic)?;
    let accepted = &[
        ATOMIC_ORDERING_RELAXED,
        ATOMIC_ORDERING_RELEASE,
        ATOMIC_ORDERING_SEQ_CST,
    ];
    let (ty, type_layout, address) =
        atomic_address_value(lowerer, type_args, const_args, accepted, args, 2, true)?;
    if !lowerer
        .body
        .layouts
        .compatible(type_layout, lowerer.operand_layout(&args[1])?)
    {
        return Err(atomic());
    }
    let value = lowerer.typed_operand(&args[1], ty)?;
    lowerer
        .builder
        .ins()
        .atomic_store(MemFlagsData::new(), value, address);
    lowerer.goto(target)
}
