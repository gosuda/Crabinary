//! MIR place projection to B5 places and projection layouts.

use rustc_abi::{FieldIdx, VariantIdx};
use rustc_middle::mir::{Body as MirBody, Local, Place as MirPlace, PlaceElem};
use rustc_middle::ty::Ty;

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
        let mut projection = Vec::with_capacity(place.projection.len());
        for elem in place.projection {
            let (kind, next) = projection_step(current, &elem)?;
            let layout = match kind {
                ProjectionKind::Downcast(variant) => self.variant_layout_id(
                    &mut tables.layouts,
                    next,
                    rustc_abi::VariantIdx::from_u32(variant),
                )?,
                _ => self.layout_id(&mut tables.layouts, next)?,
            };
            projection.push(B5Projection { kind, layout });
            current = next;
        }
        Ok(Place {
            local: local_id(place.local)?,
            projection,
        })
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
