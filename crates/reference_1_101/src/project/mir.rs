//! MIR place, operand, statement and temporary-binding projection.

mod coroutine;

use std::collections::BTreeSet;

use instance::constant::{ConstScalar, ConstValue, Constant};
use instance::layout::LayoutId;
use instance::mir::{
    Operand, Place, Projection, ProjectionKind, Rvalue, SourceLoc, Statement, StatementKind,
};
use receipt::capability::{
    Capability, capability_for_generate_construct, generate_arch_capability,
};
use rustc_attr_ir::lang_items::LangItem;
use rustc_hir::def_id::DefId;
use rustc_middle::middle::codegen_fn_attrs::TargetFeatureKind;
use rustc_middle::mir::{self, NonDivergingIntrinsic, ProjectionElem};
use rustc_middle::ty::{Instance, Ty, TyCtxt};

use super::ProjectionError;
use super::constant::intern_const_operand;
use super::function::FnLowerer;
use super::layout::{intern_layout, variant_layout_id};
use super::rvalue::lower_rvalue;

/// Projects one MIR statement, appending zero or more B5 statements to `out`.
pub(super) fn lower_statement<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    stmt: &mir::Statement<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<(), ProjectionError> {
    let loc = cx.loc(stmt.source_info)?;
    match &stmt.kind {
        mir::StatementKind::Assign(pair) => lower_assignment(cx, loc, pair, out),
        mir::StatementKind::SetDiscriminant {
            place,
            variant_index,
        } => {
            let lowered = lower_place(cx, **place)?;
            out.push(Statement {
                loc,
                kind: StatementKind::SetDiscriminant {
                    place: lowered,
                    variant: variant_index.as_u32(),
                },
            });
            Ok(())
        }
        mir::StatementKind::Intrinsic(intrinsic) => lower_non_diverging(cx, loc, intrinsic, out),
        mir::StatementKind::Coverage(_) => Err(ProjectionError::construct(
            "instrument-coverage",
            "MIR coverage statement requires coverage instrumentation",
        )),
        _ => Ok(()),
    }
}

fn lower_assignment<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    pair: &(mir::Place<'tcx>, mir::Rvalue<'tcx>),
    out: &mut Vec<Statement>,
) -> Result<(), ProjectionError> {
    if let mir::Rvalue::Aggregate(kind, fields) = &pair.1
        && matches!(**kind, mir::AggregateKind::Coroutine(..))
        && !fields.is_empty()
    {
        return coroutine::lower_captures(cx, loc, (pair.0, &fields.raw), out);
    }
    let place = lower_place(cx, pair.0)?;
    let dest_ty = cx.place_ty(pair.0);
    let value = lower_rvalue(cx, loc, dest_ty, &pair.1, out)?;
    out.push(Statement {
        loc,
        kind: StatementKind::Assign { place, value },
    });
    Ok(())
}

fn lower_non_diverging<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    intrinsic: &NonDivergingIntrinsic<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<(), ProjectionError> {
    let kind = match intrinsic {
        NonDivergingIntrinsic::Assume(op) => StatementKind::Assume(lower_operand(cx, op)?),
        NonDivergingIntrinsic::CopyNonOverlapping(copy) => StatementKind::CopyNonOverlapping {
            source: lower_operand(cx, &copy.src)?,
            destination: lower_operand(cx, &copy.dst)?,
            count: lower_operand(cx, &copy.count)?,
        },
    };
    out.push(Statement { loc, kind });
    Ok(())
}

/// Projects one MIR [`mir::Place`] with layout-resolved projection steps.
pub(super) fn lower_place<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    place: mir::Place<'tcx>,
) -> Result<Place, ProjectionError> {
    let local = cx.local_map[place.local.as_usize()];
    let mut current_ty = cx.mono_ty(cx.mir.local_decls[place.local].ty);
    let mut current_variant: Option<rustc_abi::VariantIdx> = None;
    let mut projection = Vec::with_capacity(place.projection.len());
    for elem in place.projection {
        let step = lower_projection_step(cx, &mut current_ty, &mut current_variant, elem)?;
        if let Some(step) = step {
            projection.push(step);
        }
    }
    Ok(Place { local, projection })
}

fn lower_projection_step<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    current_ty: &mut Ty<'tcx>,
    current_variant: &mut Option<rustc_abi::VariantIdx>,
    elem: ProjectionElem<mir::Local, Ty<'tcx>>,
) -> Result<Option<Projection>, ProjectionError> {
    if let ProjectionElem::OpaqueCast(ty) | ProjectionElem::UnwrapUnsafeBinder(ty) = elem {
        *current_ty = cx.mono_ty(ty);
        *current_variant = None;
        return Ok(None);
    }
    if let ProjectionElem::Downcast(_, variant) = elem {
        *current_variant = Some(variant);
        let layout = variant_layout_id(cx.tables, *current_ty, variant)?;
        return Ok(Some(Projection {
            kind: ProjectionKind::Downcast(variant.as_u32()),
            layout,
        }));
    }
    let next_place_ty = mir::PlaceTy {
        ty: *current_ty,
        variant_index: *current_variant,
    }
    .projection_ty(cx.tables.tcx, elem);
    let step_ty = cx.mono_ty(next_place_ty.ty);
    let layout = intern_layout(cx.tables, step_ty)?;
    let kind = lower_elem_kind(cx, elem)?;
    *current_ty = step_ty;
    *current_variant = next_place_ty.variant_index;
    Ok(Some(Projection { kind, layout }))
}

fn lower_elem_kind<'tcx>(
    cx: &FnLowerer<'_, 'tcx>,
    elem: ProjectionElem<mir::Local, Ty<'tcx>>,
) -> Result<ProjectionKind, ProjectionError> {
    match elem {
        ProjectionElem::Deref => Ok(ProjectionKind::Deref),
        ProjectionElem::Field(field, _) => Ok(ProjectionKind::Field(field.as_u32())),
        ProjectionElem::Index(local) => Ok(ProjectionKind::Index(cx.local_map[local.as_usize()])),
        ProjectionElem::ConstantIndex {
            offset,
            from_end,
            min_length: _,
        } => Ok(ProjectionKind::ConstantIndex { offset, from_end }),
        ProjectionElem::Subslice { from, to, from_end } => {
            Ok(ProjectionKind::Subslice { from, to, from_end })
        }
        other => Err(ProjectionError::unknown(format!(
            "unsupported place projection {other:?}"
        ))),
    }
}

/// Projects one MIR [`mir::Operand`].
pub(super) fn lower_operand<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    operand: &mir::Operand<'tcx>,
) -> Result<Operand, ProjectionError> {
    match operand {
        mir::Operand::Copy(place) => lower_place(cx, *place).map(Operand::Copy),
        mir::Operand::Move(place) => lower_place(cx, *place).map(Operand::Move),
        mir::Operand::Constant(constant) => {
            intern_const_operand(cx.tables, cx.instance, constant).map(Operand::Constant)
        }
        mir::Operand::RuntimeChecks(checks) => lower_runtime_checks(cx, *checks),
    }
}

fn lower_runtime_checks(
    cx: &mut FnLowerer<'_, '_>,
    checks: mir::RuntimeChecks,
) -> Result<Operand, ProjectionError> {
    let flag = checks.value(cx.tables.tcx.sess);
    let layout = intern_layout(cx.tables, cx.tables.tcx.types.bool)?;
    let value = ConstValue::Scalar(ConstScalar::Int(u128::from(flag)));
    cx.tables
        .push_constant(Constant { layout, value })
        .map(Operand::Constant)
}

pub(super) fn bind_temp<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    ty: Ty<'tcx>,
    value: Rvalue,
    out: &mut Vec<Statement>,
) -> Result<Place, ProjectionError> {
    let layout = intern_layout(cx.tables, ty)?;
    bind_temp_with_layout(cx, loc, layout, value, out)
}

pub(super) fn bind_temp_with_layout(
    cx: &mut FnLowerer<'_, '_>,
    loc: SourceLoc,
    layout: LayoutId,
    value: Rvalue,
    out: &mut Vec<Statement>,
) -> Result<Place, ProjectionError> {
    let local = cx.alloc_temp_layout(layout)?;
    let place = Place {
        local,
        projection: Vec::new(),
    };
    out.push(Statement {
        loc,
        kind: StatementKind::Assign {
            place: place.clone(),
            value,
        },
    });
    Ok(place)
}

pub(super) fn usize_const_operand(
    cx: &mut FnLowerer<'_, '_>,
    bits: u128,
) -> Result<Operand, ProjectionError> {
    let layout = intern_layout(cx.tables, cx.tables.tcx.types.usize)?;
    let value = ConstValue::Scalar(ConstScalar::Int(bits));
    cx.tables
        .push_constant(Constant { layout, value })
        .map(Operand::Constant)
}

pub(super) fn record_requirements<'tcx>(
    tcx: TyCtxt<'tcx>,
    instance: Instance<'tcx>,
    body: &mir::Body<'tcx>,
    required: &mut BTreeSet<Capability>,
) {
    let inlined = body
        .source_scopes
        .iter()
        .filter_map(|scope| scope.inlined.map(|(callee, _)| callee));
    let mut coroutine = body.coroutine.is_some();
    for function in std::iter::once(instance).chain(inlined) {
        coroutine = coroutine || tcx.is_coroutine(function.def_id());
        let attrs = tcx.codegen_instance_attrs(function.def);
        if !attrs.target_features.is_empty() && core_arch_item(tcx, function.def_id()) {
            required.extend(
                attrs
                    .target_features
                    .iter()
                    .filter(|feature| feature.kind != TargetFeatureKind::Implied)
                    .map(|feature| generate_arch_capability(feature.name.as_str())),
            );
        }
    }
    if coroutine {
        required.insert(capability_for_generate_construct("coroutine"));
    }
}

fn core_arch_item(tcx: TyCtxt<'_>, mut item: DefId) -> bool {
    if tcx
        .lang_items()
        .get(LangItem::Sized)
        .is_none_or(|id| id.krate != item.krate)
    {
        return false;
    }
    while let Some(parent) = tcx.opt_parent(item) {
        if tcx
            .opt_item_name(parent)
            .is_some_and(|name| name.as_str() == "core_arch")
        {
            return tcx
                .opt_item_name(item)
                .is_some_and(|name| matches!(name.as_str(), "x86" | "x86_64"));
        }
        item = parent;
    }
    false
}

pub(super) fn record_assembly<'tcx>(
    tcx: TyCtxt<'tcx>,
    instance: Instance<'tcx>,
    body: &mir::Body<'tcx>,
    required: &mut BTreeSet<Capability>,
) {
    let reachable = mir::traversal::mono_reachable_as_bitset(body, tcx, instance);
    for index in reachable.iter() {
        if let mir::TerminatorKind::InlineAsm {
            asm_macro,
            operands,
            targets,
            ..
        } = &body.basic_blocks[index].terminator().kind
        {
            let construct =
                super::terminator::assembly_construct(*asm_macro, operands, targets.len());
            required.insert(capability_for_generate_construct(construct));
        }
    }
}
