use instance::layout::LayoutId;
use instance::terminator::{
    ATOMIC_ORDERING_ACQ_REL, ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED,
    ATOMIC_ORDERING_RELEASE, ATOMIC_ORDERING_SEQ_CST,
};
use rustc_middle::ty::{self, GenericArgKind, Instance};

use super::super::ProjectionError;
use super::super::function::FnLowerer;
use super::super::layout::intern_layout;

pub(super) fn generic_args<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    inst: Instance<'tcx>,
    intrinsic_name: &str,
) -> Result<(Vec<LayoutId>, Vec<u128>), ProjectionError> {
    let mut type_args = Vec::new();
    let mut const_args = Vec::new();
    for arg in inst.args {
        push_generic_arg(cx, arg, intrinsic_name, &mut type_args, &mut const_args)?;
    }
    Ok((type_args, const_args))
}

fn intrinsic_const_bits(constant: ty::Const<'_>) -> Option<u128> {
    if let Some(scalar) = constant.try_to_leaf() {
        return Some(scalar.to_bits(scalar.size()));
    }
    let value = constant.try_to_value()?;
    let ty::Adt(def, _) = value.ty.kind() else {
        return None;
    };
    if !def.is_enum() {
        return None;
    }
    let branch = constant.try_to_branch()?;
    if branch.len() != 1 {
        return None;
    }
    let scalar = branch[0].try_to_leaf()?;
    Some(scalar.to_bits(scalar.size()))
}

fn boundary_atomic_ordering(bits: u128) -> Option<u128> {
    let ordering = compiler_atomic_ordering(bits)?;
    Some(match ordering {
        ty::AtomicOrdering::Relaxed => ATOMIC_ORDERING_RELAXED,
        ty::AtomicOrdering::Release => ATOMIC_ORDERING_RELEASE,
        ty::AtomicOrdering::Acquire => ATOMIC_ORDERING_ACQUIRE,
        ty::AtomicOrdering::AcqRel => ATOMIC_ORDERING_ACQ_REL,
        ty::AtomicOrdering::SeqCst => ATOMIC_ORDERING_SEQ_CST,
    })
}

fn normalize_ordering(bits: u128, ordering_argument: bool) -> Result<u128, ProjectionError> {
    if !ordering_argument {
        return Ok(bits);
    }
    boundary_atomic_ordering(bits)
        .ok_or_else(|| ProjectionError::unknown("invalid atomic ordering intrinsic const generic"))
}

fn compiler_atomic_ordering(bits: u128) -> Option<ty::AtomicOrdering> {
    let value = u32::try_from(bits).ok()?;
    [
        ty::AtomicOrdering::Relaxed,
        ty::AtomicOrdering::Release,
        ty::AtomicOrdering::Acquire,
        ty::AtomicOrdering::AcqRel,
        ty::AtomicOrdering::SeqCst,
    ]
    .into_iter()
    .find(|ordering| *ordering as u32 == value)
}

fn push_generic_arg<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    arg: ty::GenericArg<'tcx>,
    intrinsic_name: &str,
    type_args: &mut Vec<LayoutId>,
    const_args: &mut Vec<u128>,
) -> Result<(), ProjectionError> {
    match arg.kind() {
        GenericArgKind::Type(ty) => {
            type_args.push(intern_layout(cx.tables, cx.mono_ty(ty))?);
        }
        GenericArgKind::Const(ct) => {
            let mono = cx.tables.monomorphize(cx.instance, ct);
            let bits = intrinsic_const_bits(mono)
                .ok_or_else(|| ProjectionError::unknown("non-scalar intrinsic const generic"))?;
            let ordering_argument = const_args.is_empty()
                && matches!(
                    intrinsic_name,
                    "atomic_load"
                        | "atomic_store"
                        | "atomic_fence"
                        | "atomic_xchg"
                        | "atomic_xadd"
                        | "atomic_xsub"
                        | "atomic_and"
                        | "atomic_or"
                        | "atomic_xor"
                        | "atomic_nand"
                        | "atomic_umax"
                        | "atomic_umin"
                        | "atomic_max"
                        | "atomic_min"
                );
            const_args.push(normalize_ordering(bits, ordering_argument)?);
        }
        GenericArgKind::Lifetime(_) => {}
    }
    Ok(())
}
