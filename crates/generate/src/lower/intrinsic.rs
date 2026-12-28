//! Exact bounded intrinsic lowerings.

use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Type, types};
use instance::layout::{LayoutId, Repr, Scalar};
use instance::mir::{BlockId, Operand, Place};
use instance::terminator::{
    ATOMIC_ORDERING_ACQ_REL, ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED,
    ATOMIC_ORDERING_RELEASE, ATOMIC_ORDERING_SEQ_CST, Callee, UnwindAction,
};
use receipt::capability::{Capability, capability_for_generate_construct};

use super::terminator::CallSite;

mod cas;
mod rmw;
mod shape;
mod xchg;
use super::{Lowered, Lowerer, place, unsupported};
use shape::{atomic_type, constant_address_compatible};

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
    if let Some(operation) = rmw::integer_rmw_operation(name) {
        return rmw::atomic_integer_rmw(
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
        "atomic_fence" | "atomic_singlethreadfence" => atomic_fence(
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

fn valid_cas_ordering(const_args: &[u128]) -> bool {
    matches!(
        const_args,
        [success, failure]
            if [
                ATOMIC_ORDERING_RELAXED,
                ATOMIC_ORDERING_ACQUIRE,
                ATOMIC_ORDERING_RELEASE,
                ATOMIC_ORDERING_ACQ_REL,
                ATOMIC_ORDERING_SEQ_CST,
            ]
            .contains(success)
            && [
                ATOMIC_ORDERING_RELAXED,
                ATOMIC_ORDERING_ACQUIRE,
                ATOMIC_ORDERING_SEQ_CST,
            ]
            .contains(failure)
    )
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
