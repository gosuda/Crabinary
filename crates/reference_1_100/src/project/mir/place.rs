//! MIR place projection to B5 places and projection layouts.

use rustc_abi::{FieldIdx, VariantIdx};
use rustc_middle::mir::{Body as MirBody, Local, Place as MirPlace, PlaceElem};
use rustc_middle::ty::Ty;

use instance::layout::{Fields, Layout, LayoutId, Variants};
use instance::mir::{LocalId, Place, Projection as B5Projection, ProjectionKind};

use super::super::error::ProjectError;
use super::{Projection, narrow_u32};

fn local_id(local: Local) -> Result<LocalId, ProjectError> {
    Ok(LocalId(narrow_u32(local.as_usize())?))
}

pub(super) fn field_u32(field: FieldIdx) -> Result<u32, ProjectError> {
    narrow_u32(field.index())
}

pub(super) fn variant_u32(variant: VariantIdx) -> u32 {
    variant.as_u32()
}

fn deref_ty(ty: Ty<'_>) -> Result<Ty<'_>, ProjectError> {
    match *ty.kind() {
        rustc_middle::ty::Ref(_, inner, _) | rustc_middle::ty::RawPtr(inner, _) => Ok(inner),
        rustc_middle::ty::Adt(def, args) if def.is_box() => Ok(args.type_at(0)),
        _ => Err(ProjectError::Unsupported("deref of non-pointer")),
    }
}

fn element_ty(ty: Ty<'_>) -> Result<Ty<'_>, ProjectError> {
    match *ty.kind() {
        rustc_middle::ty::Array(element, _) | rustc_middle::ty::Slice(element) => Ok(element),
        _ => Err(ProjectError::Unsupported("index into non-array")),
    }
}

fn simple_step<'tcx>(
    current: Ty<'tcx>,
    elem: &PlaceElem<'tcx>,
) -> Option<Result<(ProjectionKind, Ty<'tcx>), ProjectError>> {
    match elem {
        PlaceElem::Deref => Some(deref_ty(current).map(|next| (ProjectionKind::Deref, next))),
        PlaceElem::Field(field, ty) => {
            Some(field_u32(*field).map(|field| (ProjectionKind::Field(field), *ty)))
        }
        PlaceElem::Downcast(_, variant) => Some(Ok((
            ProjectionKind::Downcast(variant_u32(*variant)),
            current,
        ))),
        PlaceElem::OpaqueCast(_) | PlaceElem::UnwrapUnsafeBinder(_) | PlaceElem::PhantomDeref => {
            Some(Err(ProjectError::Unsupported("opaque place projection")))
        }
        PlaceElem::Index(_) | PlaceElem::ConstantIndex { .. } | PlaceElem::Subslice { .. } => None,
    }
}

fn indexed_step<'tcx>(
    current: Ty<'tcx>,
    elem: &PlaceElem<'tcx>,
) -> Result<(ProjectionKind, Ty<'tcx>), ProjectError> {
    match elem {
        PlaceElem::Index(local) => Ok((
            ProjectionKind::Index(local_id(*local)?),
            element_ty(current)?,
        )),
        PlaceElem::ConstantIndex {
            offset,
            min_length: _,
            from_end,
        } => Ok((
            ProjectionKind::ConstantIndex {
                offset: *offset,
                from_end: *from_end,
            },
            element_ty(current)?,
        )),
        PlaceElem::Subslice { from, to, from_end } => Ok((
            ProjectionKind::Subslice {
                from: *from,
                to: *to,
                from_end: *from_end,
            },
            current,
        )),
        _ => Err(ProjectError::Unsupported("unknown indexed projection")),
    }
}

impl<'tcx> Projection<'tcx> {
    pub(super) fn place(
        &mut self,
        tables: &mut super::super::Tables,
        body: &MirBody<'tcx>,
        place: &MirPlace<'tcx>,
    ) -> Result<Place, ProjectError> {
        let mut current = body.local_decls[place.local].ty;
        let mut current_layout = self.layout_id(&mut tables.layouts, current)?;
        let mut projection = Vec::with_capacity(place.projection.len());
        for elem in place.projection {
            let (kind, next) = projection_step(current, &elem)?;
            let layout_from_current = usize::try_from(current_layout.0)
                .ok()
                .and_then(|index| tables.layouts.get(index))
                .and_then(|layout| derived_layout(layout, current_layout, kind));
            let layout = match layout_from_current {
                Some(layout) => layout,
                None => self.missing_layout(tables, next, kind)?,
            };
            projection.push(B5Projection { kind, layout });
            current_layout = layout;
            current = next;
        }
        Ok(Place {
            local: local_id(place.local)?,
            projection,
        })
    }

    fn missing_layout(
        &mut self,
        tables: &mut super::super::Tables,
        next: Ty<'tcx>,
        kind: ProjectionKind,
    ) -> Result<LayoutId, ProjectError> {
        match kind {
            ProjectionKind::Downcast(variant) => self.variant_layout_id(
                &mut tables.layouts,
                next,
                rustc_abi::VariantIdx::from_u32(variant),
            ),
            _ => self.layout_id(&mut tables.layouts, next),
        }
    }
}

fn projection_step<'tcx>(
    current: Ty<'tcx>,
    elem: &PlaceElem<'tcx>,
) -> Result<(ProjectionKind, Ty<'tcx>), ProjectError> {
    if let Some(result) = simple_step(current, elem) {
        return result;
    }
    indexed_step(current, elem)
}

fn field_layout(layout: &Layout, field: u32) -> Option<LayoutId> {
    let index = usize::try_from(field).ok()?;
    match &layout.fields {
        Fields::Offsets(fields) => fields.get(index).map(|field| field.layout),
        Fields::Union(members) => members.get(index).copied(),
        _ => None,
    }
}

fn element_layout(layout: &Layout) -> Option<LayoutId> {
    match &layout.fields {
        Fields::Array { element, .. } => Some(*element),
        _ => None,
    }
}

fn variant_layout(layout: &Layout, current_layout: LayoutId, variant: u32) -> Option<LayoutId> {
    let index = usize::try_from(variant).ok()?;
    match &layout.variants {
        Variants::Multiple { variants, .. } => variants.get(index).map(|variant| variant.layout),
        Variants::Single { index, .. } => (variant == *index).then_some(current_layout),
        Variants::Empty => None,
    }
}

fn derived_layout(
    layout: &Layout,
    current_layout: LayoutId,
    kind: ProjectionKind,
) -> Option<LayoutId> {
    match kind {
        ProjectionKind::Field(field) => field_layout(layout, field),
        ProjectionKind::Deref => layout.pointee,
        ProjectionKind::Index(_) | ProjectionKind::ConstantIndex { .. } => element_layout(layout),
        ProjectionKind::Downcast(variant) => variant_layout(layout, current_layout, variant),
        ProjectionKind::Subslice { .. } => None,
    }
}

pub(super) fn place_type<'tcx>(
    body: &MirBody<'tcx>,
    place: &MirPlace<'tcx>,
) -> Result<Ty<'tcx>, ProjectError> {
    let mut current = body.local_decls[place.local].ty;
    for elem in place.projection {
        current = match elem {
            PlaceElem::Deref => deref_ty(current)?,
            PlaceElem::Field(_, ty) => ty,
            PlaceElem::Index(_) | PlaceElem::ConstantIndex { .. } => element_ty(current)?,
            PlaceElem::Subslice { .. } | PlaceElem::Downcast(..) => current,
            PlaceElem::OpaqueCast(_)
            | PlaceElem::UnwrapUnsafeBinder(_)
            | PlaceElem::PhantomDeref => {
                return Err(ProjectError::Unsupported("opaque place projection"));
            }
        };
    }
    Ok(current)
}
