//! Exact bounded intrinsic lowerings.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AtomicRmwOp, InstBuilder, MemFlagsData, Type, types};
use instance::layout::{LayoutId, Repr, Scalar};
use instance::mir::{BlockId, Operand, Place};
use instance::terminator::{ATOMIC_ORDERING_SEQ_CST, Callee, UnwindAction};
use receipt::capability::{Capability, capability_for_generate_construct};

use super::terminator::CallSite;
use super::{Lowered, Lowerer, memory, place, scalar_value_type, unsupported};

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
    if !name.starts_with("atomic_") {
        return Err(unsupported());
    }
    if unwind != UnwindAction::Unreachable {
        return Err(capability_for_generate_construct("unwind"));
    }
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
    match name.as_str() {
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
        "atomic_xchg" | "atomic_cxchg" => atomic_exchange(
            lowerer,
            name,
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

fn exact_seqcst_memory(const_args: &[u128]) -> bool {
    const_args == [ATOMIC_ORDERING_SEQ_CST, 0]
}

fn exact_seqcst_fence(const_args: &[u128]) -> bool {
    const_args == [ATOMIC_ORDERING_SEQ_CST]
}

fn exact_seqcst_rmw(const_args: &[u128]) -> bool {
    const_args == [ATOMIC_ORDERING_SEQ_CST]
}

fn exact_seqcst_cas(const_args: &[u128]) -> bool {
    const_args == [ATOMIC_ORDERING_SEQ_CST, ATOMIC_ORDERING_SEQ_CST]
}

fn atomic_type(lowerer: &Lowerer<'_>, type_args: &[LayoutId]) -> Lowered<(Type, LayoutId)> {
    let [layout_id] = type_args else {
        return Err(atomic());
    };
    let layout = lowerer.layout_of(*layout_id)?;
    let Repr::Scalar(scalar) = layout.repr else {
        return Err(atomic());
    };
    match scalar {
        Scalar::Int { bits: 8..=64, .. } => scalar_value_type(scalar).map(|ty| (ty, *layout_id)),
        Scalar::Pointer => Ok((types::I64, *layout_id)),
        Scalar::Int { .. } | Scalar::Float { .. } => Err(atomic()),
    }
}

fn atomic_address_value(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    value_count: usize,
) -> Lowered<(Type, LayoutId, cranelift_codegen::ir::Value)> {
    if !exact_seqcst_memory(const_args) || args.len() != value_count {
        return Err(atomic());
    }
    let (ty, type_layout) = atomic_type(lowerer, type_args)?;
    let address_layout = lowerer.operand_layout(&args[0])?;
    if !matches!(
        lowerer.layout_of(address_layout)?.repr,
        Repr::Scalar(Scalar::Pointer)
    ) {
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
    let (ty, type_layout, address) = atomic_address_value(lowerer, type_args, const_args, args, 1)?;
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
    if !type_args.is_empty() || !exact_seqcst_fence(const_args) || !args.is_empty() {
        return Err(atomic());
    }
    if lowerer.layout_of(lowerer.place_layout(destination)?)?.size != 0 {
        return Err(atomic());
    }
    lowerer.builder.ins().fence();
    lowerer.goto(target)
}

fn exact_binary_rmw_shape(const_args: &[u128], args: &[Operand]) -> bool {
    exact_seqcst_rmw(const_args) && args.len() == 2
}

fn scalar_pointer_operand(lowerer: &Lowerer<'_>, operand: &Operand) -> Lowered<bool> {
    let layout = lowerer.operand_layout(operand)?;
    Ok(matches!(
        lowerer.layout_of(layout)?.repr,
        Repr::Scalar(Scalar::Pointer)
    ))
}

fn integer_rmw_type_layouts(
    lowerer: &Lowerer<'_>,
    type_args: &[LayoutId],
    operation: AtomicRmwOp,
) -> Lowered<(Type, LayoutId, LayoutId)> {
    let [result_layout, amount_layout] = type_args else {
        return Err(atomic());
    };
    if !lowerer
        .body
        .layouts
        .compatible(*result_layout, *amount_layout)
    {
        return Err(atomic());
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
    if matches!(operation, AtomicRmwOp::Umin | AtomicRmwOp::Umax) && signed {
        return Err(atomic());
    }
    if matches!(operation, AtomicRmwOp::Smin | AtomicRmwOp::Smax) && !signed {
        return Err(atomic());
    }
    scalar_value_type(scalar).map(|ty| (ty, *result_layout, *amount_layout))
}

fn xchg_shapes_compatible(
    lowerer: &Lowerer<'_>,
    type_layout: LayoutId,
    args: &[Operand],
    destination: &Place,
) -> Lowered<bool> {
    if !scalar_pointer_operand(lowerer, &args[0])? {
        return Ok(false);
    }
    let value = lowerer.operand_layout(&args[1])?;
    let destination = lowerer.place_layout(destination)?;
    Ok(lowerer.body.layouts.compatible(type_layout, value)
        && lowerer.body.layouts.compatible(type_layout, destination))
}

fn atomic_xchg(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    destination: &Place,
    target: Option<BlockId>,
) -> Lowered<()> {
    let target = target.ok_or_else(atomic)?;
    if !exact_binary_rmw_shape(const_args, args) {
        return Err(atomic());
    }
    let (ty, type_layout) = atomic_type(lowerer, type_args)?;
    if !xchg_shapes_compatible(lowerer, type_layout, args, destination)? {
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

fn atomic_exchange(
    lowerer: &mut Lowerer<'_>,
    name: &str,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    destination: &Place,
    target: Option<BlockId>,
) -> Lowered<()> {
    if name == "atomic_xchg" {
        return atomic_xchg(lowerer, type_args, const_args, args, destination, target);
    }
    atomic_cxchg(lowerer, type_args, const_args, args, destination, target)
}

fn integer_cas_type(
    lowerer: &Lowerer<'_>,
    type_args: &[LayoutId],
) -> Lowered<(Type, LayoutId, Scalar)> {
    let [layout_id] = type_args else {
        return Err(atomic());
    };
    let layout = lowerer.layout_of(*layout_id)?;
    let Repr::Scalar(
        scalar @ Scalar::Int {
            bits: 8..=64,
            signed: _,
        },
    ) = layout.repr
    else {
        return Err(atomic());
    };
    scalar_value_type(scalar).map(|ty| (ty, *layout_id, scalar))
}

fn cas_shapes_compatible(
    lowerer: &Lowerer<'_>,
    type_layout: LayoutId,
    scalar: Scalar,
    args: &[Operand],
    destination: &Place,
) -> Lowered<bool> {
    if !scalar_pointer_operand(lowerer, &args[0])? {
        return Ok(false);
    }
    let expected = lowerer.operand_layout(&args[1])?;
    let replacement = lowerer.operand_layout(&args[2])?;
    let destination_layout = lowerer.layout_of(lowerer.place_layout(destination)?)?;
    let Repr::ScalarPair(first, second) = destination_layout.repr else {
        return Ok(false);
    };
    let boolean = matches!(
        second,
        Scalar::Int {
            bits: 8,
            signed: false
        }
    );
    Ok(first == scalar
        && boolean
        && lowerer.body.layouts.compatible(type_layout, expected)
        && lowerer.body.layouts.compatible(type_layout, replacement))
}

fn atomic_cxchg(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    destination: &Place,
    target: Option<BlockId>,
) -> Lowered<()> {
    let target = target.ok_or_else(atomic)?;
    if !exact_seqcst_cas(const_args) || args.len() != 3 {
        return Err(atomic());
    }
    let (ty, type_layout, scalar) = integer_cas_type(lowerer, type_args)?;
    if !cas_shapes_compatible(lowerer, type_layout, scalar, args, destination)? {
        return Err(atomic());
    }
    let address = lowerer.typed_operand(&args[0], types::I64)?;
    let expected = lowerer.typed_operand(&args[1], ty)?;
    let replacement = lowerer.typed_operand(&args[2], ty)?;
    let old = lowerer
        .builder
        .ins()
        .atomic_cas(MemFlagsData::new(), address, expected, replacement);
    let succeeded = lowerer.builder.ins().icmp(IntCC::Equal, old, expected);
    memory::write_pair_place(lowerer, destination, (old, succeeded), (ty, types::I8))?;
    lowerer.goto(target)
}

fn integer_rmw_shapes_compatible(
    lowerer: &Lowerer<'_>,
    type_layout: LayoutId,
    amount_layout: LayoutId,
    args: &[Operand],
    destination: &Place,
) -> Lowered<bool> {
    if !scalar_pointer_operand(lowerer, &args[0])? {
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
    if !exact_binary_rmw_shape(const_args, args) {
        return Err(atomic());
    }
    let (ty, type_layout, amount_layout) = integer_rmw_type_layouts(lowerer, type_args, operation)?;
    if !integer_rmw_shapes_compatible(lowerer, type_layout, amount_layout, args, destination)? {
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
    let (ty, type_layout, address) = atomic_address_value(lowerer, type_args, const_args, args, 2)?;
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
