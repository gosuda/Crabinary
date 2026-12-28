//! MIR cast and pointer-coercion lowering (fn reification, closure fn pointers, unsizing).

use instance::constant::{ConstScalar, ConstValue, Constant, RelocTarget};
use instance::layout::LayoutId;
use instance::mir::{
    BinaryOp, CastKind, Operand, Place, Projection, ProjectionKind, Rvalue, SourceLoc, Statement,
    UnaryOp,
};
use rustc_abi::BackendRepr;
use rustc_hir::def_id::DefId;
use rustc_middle::mir::{self, CastKind as MirCastKind};
use rustc_middle::ty::adjustment::PointerCoercion;
use rustc_middle::ty::{self, Instance, Ty};

use super::ProjectionError;
use super::constant::{intern_const_value, intern_vtable_const};
use super::function::FnLowerer;
use super::layout::{intern_layout, layout_of, pointer_pointee};
use super::mir::{bind_temp, bind_temp_with_layout, lower_operand, usize_const_operand};

struct UpcastRequest<'tcx> {
    tail_a: Ty<'tcx>,
    tail_b: Ty<'tcx>,
    principal_a: Option<DefId>,
    principal_b: Option<DefId>,
}

/// Lowers one MIR [`MirCastKind`] rvalue into B5 statements and a final [`Rvalue`].
pub(super) fn lower_cast<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    kind: MirCastKind,
    operand: &mir::Operand<'tcx>,
    to_ty: Ty<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<Rvalue, ProjectionError> {
    let to_layout = intern_layout(cx.tables, to_ty)?;
    if let MirCastKind::PointerCoercion(coercion, _) = kind {
        return lower_pointer_coercion(cx, loc, coercion, operand, to_ty, to_layout, out);
    }
    let b5_kind = map_scalar_cast_kind(kind);
    Ok(Rvalue::Cast {
        kind: b5_kind,
        operand: lower_operand(cx, operand)?,
        layout: to_layout,
    })
}

fn map_scalar_cast_kind(kind: MirCastKind) -> CastKind {
    match kind {
        MirCastKind::IntToInt => CastKind::IntToInt,
        MirCastKind::IntToFloat => CastKind::IntToFloat,
        MirCastKind::FloatToInt => CastKind::FloatToInt,
        MirCastKind::FloatToFloat => CastKind::FloatToFloat,
        MirCastKind::PtrToPtr | MirCastKind::PointerCoercion(..) => CastKind::PtrToPtr,
        MirCastKind::FnPtrToPtr => CastKind::FnPtrToPtr,
        MirCastKind::PointerExposeProvenance => CastKind::PtrToAddress,
        MirCastKind::PointerWithExposedProvenance => CastKind::AddressToPtr,
        MirCastKind::Transmute | MirCastKind::BoxDerefTransmute | MirCastKind::Subtype => {
            CastKind::Transmute
        }
    }
}

fn lower_pointer_coercion<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    coercion: PointerCoercion,
    operand: &mir::Operand<'tcx>,
    to_ty: Ty<'tcx>,
    to_layout: LayoutId,
    out: &mut Vec<Statement>,
) -> Result<Rvalue, ProjectionError> {
    let from_ty = cx.operand_ty(operand);
    match coercion {
        PointerCoercion::ReifyFnPointer(_) => reify_fn_def(cx, from_ty, to_layout),
        PointerCoercion::ClosureFnPointer(_) => reify_closure(cx, from_ty, to_layout),
        PointerCoercion::UnsafeFnPointer => Ok(Rvalue::Cast {
            kind: CastKind::Transmute,
            operand: lower_operand(cx, operand)?,
            layout: to_layout,
        }),
        PointerCoercion::MutToConstPointer | PointerCoercion::ArrayToPointer => Ok(Rvalue::Cast {
            kind: CastKind::PtrToPtr,
            operand: lower_operand(cx, operand)?,
            layout: to_layout,
        }),
        PointerCoercion::Unsize => {
            let src = lower_operand(cx, operand)?;
            lower_unsize_value(cx, loc, src, from_ty, to_ty, out)
        }
    }
}

fn reify_fn_def<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    from_ty: Ty<'tcx>,
    to_layout: LayoutId,
) -> Result<Rvalue, ProjectionError> {
    let ty::FnDef(def_id, args) = *from_ty.kind() else {
        return Err(ProjectionError::unknown("ReifyFnPointer expects FnDef"));
    };
    let clean_args = args
        .no_bound_vars()
        .ok_or_else(|| ProjectionError::unknown("unsubstituted bound vars in ReifyFnPointer"))?;
    let inst =
        Instance::resolve_for_fn_ptr(cx.tables.tcx, cx.tables.typing_env, def_id, clean_args)
            .ok_or_else(|| ProjectionError::unknown("unresolved FnDef pointer coercion"))?;
    intern_fn_symbol_rvalue(cx, inst, to_layout)
}

fn reify_closure<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    from_ty: Ty<'tcx>,
    to_layout: LayoutId,
) -> Result<Rvalue, ProjectionError> {
    let ty::Closure(def_id, args) = *from_ty.kind() else {
        return Err(ProjectionError::unknown("ClosureFnPointer expects Closure"));
    };
    let inst = Instance::resolve_closure(cx.tables.tcx, def_id, args, ty::ClosureKind::FnOnce);
    intern_fn_symbol_rvalue(cx, inst, to_layout)
}

fn intern_fn_symbol_rvalue<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    inst: Instance<'tcx>,
    to_layout: LayoutId,
) -> Result<Rvalue, ProjectionError> {
    let sym = cx.tables.intern_function_symbol(inst)?;
    let value = ConstValue::Scalar(ConstScalar::Pointer {
        target: RelocTarget::Symbol(sym),
        addend: 0,
    });
    let id = cx.tables.push_constant(Constant {
        layout: to_layout,
        value,
    })?;
    Ok(Rvalue::Use(Operand::Constant(id)))
}

fn lower_unsize_value<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    src: Operand,
    from_ty: Ty<'tcx>,
    to_ty: Ty<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<Rvalue, ProjectionError> {
    if let (Some(a), Some(b)) = (pointer_pointee(from_ty), pointer_pointee(to_ty)) {
        return unsize_raw_or_ref(cx, loc, src, from_ty, a, b, out);
    }
    match (from_ty.kind(), to_ty.kind()) {
        (ty::Adt(def_a, _), ty::Adt(def_b, _)) if def_a == def_b && def_a.is_struct() => {
            unsize_struct_wrapper(cx, loc, src, from_ty, to_ty, out)
        }
        _ => Err(ProjectionError::unknown(format!(
            "unsupported Unsize coercion {from_ty} -> {to_ty}"
        ))),
    }
}

fn unsize_raw_or_ref<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    src: Operand,
    from_ptr_ty: Ty<'tcx>,
    src_pointee: Ty<'tcx>,
    dst_pointee: Ty<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<Rvalue, ProjectionError> {
    let from_layout = layout_of(cx.tables, from_ptr_ty)?;
    let is_wide = matches!(from_layout.backend_repr, BackendRepr::ScalarPair { .. });
    let (thin_data, old_meta) = if is_wide {
        let (data, metadata) = split_wide_pointer(cx, loc, src, from_ptr_ty, out)?;
        (data, Some(metadata))
    } else {
        (src, None)
    };
    let meta = compute_unsized_meta(cx, loc, src_pointee, dst_pointee, old_meta, out)?;
    Ok(Rvalue::WidePointer {
        data: thin_data,
        metadata: meta,
    })
}

pub(super) fn split_wide_pointer<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    src: Operand,
    from_ptr_ty: Ty<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<(Operand, Operand), ProjectionError> {
    let held = bind_temp(cx, loc, from_ptr_ty, Rvalue::Use(src), out)?;
    let unit_ptr_ty = Ty::new_mut_ptr(cx.tables.tcx, cx.tables.tcx.types.unit);
    let unit_ptr_layout = intern_layout(cx.tables, unit_ptr_ty)?;
    let thin = bind_temp_with_layout(
        cx,
        loc,
        unit_ptr_layout,
        Rvalue::Cast {
            kind: CastKind::PtrToPtr,
            operand: Operand::Copy(held.clone()),
            layout: unit_ptr_layout,
        },
        out,
    )?;
    let vptr = bind_temp_with_layout(
        cx,
        loc,
        unit_ptr_layout,
        Rvalue::Unary {
            op: UnaryOp::PtrMetadata,
            operand: Operand::Copy(held),
        },
        out,
    )?;
    Ok((Operand::Move(thin), Operand::Move(vptr)))
}

fn compute_unsized_meta<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    source: Ty<'tcx>,
    target: Ty<'tcx>,
    old_meta: Option<Operand>,
    out: &mut Vec<Statement>,
) -> Result<Operand, ProjectionError> {
    let (tail_a, tail_b) =
        cx.tables
            .tcx
            .struct_lockstep_tails_for_codegen(source, target, cx.tables.typing_env);
    match (tail_a.kind(), tail_b.kind()) {
        (ty::Array(_, len), ty::Slice(_)) => {
            let count = len
                .try_to_target_usize(cx.tables.tcx)
                .ok_or_else(|| ProjectionError::unknown("unevaluated array length in Unsize"))?;
            usize_const_operand(cx, u128::from(count))
        }
        (ty::Dynamic(data_a, _), ty::Dynamic(data_b, _)) => {
            let old = old_meta
                .ok_or_else(|| ProjectionError::unknown("missing vtable metadata in upcast"))?;
            let req = UpcastRequest {
                tail_a,
                tail_b,
                principal_a: data_a.principal_def_id(),
                principal_b: data_b.principal_def_id(),
            };
            upcast_vtable_meta(cx, loc, &req, old, out)
        }
        (_, ty::Dynamic(data, _)) => {
            let principal = data
                .principal()
                .map(|poly| cx.tables.tcx.instantiate_bound_regions_with_erased(poly));
            let ptr_ty = Ty::new_imm_ptr(cx.tables.tcx, cx.tables.tcx.types.unit);
            let id = intern_vtable_const(cx.tables, tail_a, principal, ptr_ty)?;
            Ok(Operand::Constant(id))
        }
        _ => Err(ProjectionError::unknown(format!(
            "invalid unsized tails {tail_a} -> {tail_b}"
        ))),
    }
}

fn upcast_vtable_meta<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    req: &UpcastRequest<'tcx>,
    old_vtable: Operand,
    out: &mut Vec<Statement>,
) -> Result<Operand, ProjectionError> {
    if req.principal_a == req.principal_b || req.principal_b.is_none() {
        return Ok(old_vtable);
    }
    match cx
        .tables
        .tcx
        .supertrait_vtable_slot((req.tail_a, req.tail_b))
    {
        Some(slot) => load_vtable_slot(cx, loc, old_vtable, slot, out),
        None => Ok(old_vtable),
    }
}

pub(super) fn load_vtable_slot(
    cx: &mut FnLowerer<'_, '_>,
    loc: SourceLoc,
    vtable: Operand,
    slot_idx: usize,
    out: &mut Vec<Statement>,
) -> Result<Operand, ProjectionError> {
    let unit_ptr = Ty::new_mut_ptr(cx.tables.tcx, cx.tables.tcx.types.unit);
    let slot_ptr_ty = Ty::new_imm_ptr(cx.tables.tcx, unit_ptr);
    let slot_ptr_layout = intern_layout(cx.tables, slot_ptr_ty)?;
    let base_ptr = bind_temp_with_layout(
        cx,
        loc,
        slot_ptr_layout,
        Rvalue::Cast {
            kind: CastKind::PtrToPtr,
            operand: vtable,
            layout: slot_ptr_layout,
        },
        out,
    )?;
    let idx_const = usize_const_operand(cx, u128::try_from(slot_idx).unwrap_or(0))?;
    let elem_ptr = bind_temp_with_layout(
        cx,
        loc,
        slot_ptr_layout,
        Rvalue::Binary {
            op: BinaryOp::Offset,
            left: Operand::Move(base_ptr),
            right: idx_const,
        },
        out,
    )?;
    let unit_ptr_layout = intern_layout(cx.tables, unit_ptr)?;
    let deref_place = Place {
        local: elem_ptr.local,
        projection: vec![Projection {
            kind: ProjectionKind::Deref,
            layout: unit_ptr_layout,
        }],
    };
    bind_temp_with_layout(
        cx,
        loc,
        unit_ptr_layout,
        Rvalue::Use(Operand::Copy(deref_place)),
        out,
    )
    .map(Operand::Move)
}

fn unsize_struct_wrapper<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    src: Operand,
    from_ty: Ty<'tcx>,
    to_ty: Ty<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<Rvalue, ProjectionError> {
    let src_place = bind_temp(cx, loc, from_ty, Rvalue::Use(src), out)?;
    let src_layout = layout_of(cx.tables, from_ty)?;
    let dst_layout = layout_of(cx.tables, to_ty)?;
    let count = src_layout.fields.count();
    let mut fields = Vec::with_capacity(count);
    for idx in 0..count {
        fields.push(unsize_wrapper_field(
            cx,
            loc,
            &src_place,
            src_layout.field(&cx.tables.layout_cx, idx),
            dst_layout.field(&cx.tables.layout_cx, idx),
            idx,
            out,
        )?);
    }
    Ok(Rvalue::Aggregate {
        variant: 0,
        union_field: None,
        fields,
    })
}

fn unsize_wrapper_field<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    src_place: &Place,
    src_field: rustc_middle::ty::layout::TyAndLayout<'tcx>,
    dst_field: rustc_middle::ty::layout::TyAndLayout<'tcx>,
    idx: usize,
    out: &mut Vec<Statement>,
) -> Result<Operand, ProjectionError> {
    if src_field.is_1zst() {
        let id = intern_const_value(cx.tables, dst_field.ty, mir::ConstValue::ZeroSized)?;
        return Ok(Operand::Constant(id));
    }
    let src_field_layout = intern_layout(cx.tables, src_field.ty)?;
    let projected = Place {
        local: src_place.local,
        projection: vec![Projection {
            kind: ProjectionKind::Field(u32::try_from(idx).unwrap_or(0)),
            layout: src_field_layout,
        }],
    };
    if src_field.ty == dst_field.ty {
        return Ok(Operand::Move(projected));
    }
    let coerced_rv = lower_unsize_value(
        cx,
        loc,
        Operand::Move(projected),
        src_field.ty,
        dst_field.ty,
        out,
    )?;
    bind_temp(cx, loc, dst_field.ty, coerced_rv, out).map(Operand::Move)
}
