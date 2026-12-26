use instance::layout::LayoutId;
use rustc_middle::ty::{self, GenericArgKind, Instance};

use super::super::ProjectionError;
use super::super::function::FnLowerer;
use super::super::layout::intern_layout;

pub(super) fn generic_args<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    inst: Instance<'tcx>,
) -> Result<(Vec<LayoutId>, Vec<u128>), ProjectionError> {
    let mut type_args = Vec::new();
    let mut const_args = Vec::new();
    for arg in inst.args {
        push_generic_arg(cx, arg, &mut type_args, &mut const_args)?;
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

fn push_generic_arg<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    arg: ty::GenericArg<'tcx>,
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
            const_args.push(bits);
        }
        GenericArgKind::Lifetime(_) => {}
    }
    Ok(())
}
