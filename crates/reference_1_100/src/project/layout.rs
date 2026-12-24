//! Layout projection from pinned `rustc_abi` layouts to B5 layouts.

use rustc_abi::{
    BackendRepr, FieldsShape, Primitive, Scalar as AbiScalar, TagEncoding as AbiTagEncoding,
    VariantIdx, Variants as AbiVariants,
};
use rustc_middle::ty::layout::{LayoutCx, TyAndLayout};
use rustc_middle::ty::{self, Ty, TypingEnv};

use instance::layout::{
    Field, Fields, Layout, LayoutId, Repr, Scalar, TagEncoding, Tail, Variant, Variants,
};

use super::Projection;
use super::error::ProjectError;

type Scope<'a, 'tcx> = (
    &'a TyAndLayout<'tcx>,
    &'a LayoutCx<'tcx>,
    &'a mut Vec<Ty<'tcx>>,
);

fn scalar_of(abi: AbiScalar) -> Scalar {
    if abi.is_bool() {
        return Scalar::Bool;
    }
    match abi.primitive() {
        Primitive::Int(integer, signed) => Scalar::Int {
            bits: integer.size().bits().try_into().unwrap_or(128),
            signed,
        },
        Primitive::Float(float) => Scalar::Float {
            bits: float.size().bits().try_into().unwrap_or(128),
        },
        Primitive::Pointer(_) => Scalar::Pointer,
    }
}

fn tail_of(ty: Ty<'_>) -> Tail {
    match ty.kind() {
        ty::Slice(..) | ty::Str => Tail::Slice,
        ty::Dynamic(..) => Tail::TraitObject,
        _ => Tail::Sized,
    }
}

pub(super) fn pointee_ty(ty: Ty<'_>) -> Option<Ty<'_>> {
    match *ty.kind() {
        ty::Ref(_, inner, _) | ty::RawPtr(inner, _) => Some(inner),
        ty::Adt(def, args) if def.is_box() => Some(args.type_at(0)),
        _ => None,
    }
}

fn repr_of(backend: BackendRepr, ty: Ty<'_>) -> Result<Repr, ProjectError> {
    match backend {
        BackendRepr::Scalar(value) => Ok(Repr::Scalar(scalar_of(value))),
        BackendRepr::ScalarPair { a, b, .. } => Ok(Repr::ScalarPair(scalar_of(a), scalar_of(b))),
        BackendRepr::SimdVector { element, count } => Ok(Repr::Vector {
            element: scalar_of(element),
            count: count.as_u64(),
        }),
        BackendRepr::Memory { .. } => Ok(Repr::Memory(tail_of(ty))),
        BackendRepr::SimdScalableVector { .. } => Err(ProjectError::Unsupported("scalable vector")),
    }
}

fn niche_ends(range: std::range::RangeInclusive<VariantIdx>) -> Result<(u32, u32), ProjectError> {
    use std::ops::{Bound, RangeBounds};

    let first = match range.start_bound() {
        Bound::Included(value) | Bound::Excluded(value) => Ok(value.as_u32()),
        Bound::Unbounded => Err(ProjectError::Unsupported("unbounded niche range")),
    }?;
    let last = match range.end_bound() {
        Bound::Included(value) | Bound::Excluded(value) => Ok(value.as_u32()),
        Bound::Unbounded => Err(ProjectError::Unsupported("unbounded niche range")),
    }?;
    Ok((first, last))
}

fn tag_encoding(encoding: &AbiTagEncoding<VariantIdx>) -> Result<TagEncoding, ProjectError> {
    match encoding {
        AbiTagEncoding::Direct => Ok(TagEncoding::Direct),
        AbiTagEncoding::Niche {
            untagged_variant,
            niche_variants,
            niche_start,
        } => {
            let (first, last) = niche_ends(*niche_variants)?;
            Ok(TagEncoding::Niche {
                untagged: untagged_variant.as_u32(),
                first,
                last,
                niche_start: *niche_start,
            })
        }
    }
}

impl<'tcx> Projection<'tcx> {
    /// The B5 layout of one monomorphic type, added to `layouts`.
    pub(super) fn layout_id(
        &mut self,
        layouts: &mut Vec<Layout>,
        ty: Ty<'tcx>,
    ) -> Result<LayoutId, ProjectError> {
        self.layout_id_inner(layouts, ty, &mut Vec::new())
    }

    /// The layout of one variant of `ty`: the type itself when it is the only variant; an uninhabited variant of a single-variant type keeps its own fields.
    pub(super) fn variant_layout_id(
        &mut self,
        layouts: &mut Vec<Layout>,
        ty: Ty<'tcx>,
        variant: VariantIdx,
    ) -> Result<LayoutId, ProjectError> {
        let cx = LayoutCx::new(self.tcx, TypingEnv::fully_monomorphized());
        let tl = self
            .tcx
            .layout_of(TypingEnv::fully_monomorphized().as_query_input(ty))
            .map_err(|error| ProjectError::Reference(format!("layout of {ty}: {error:?}")))?;
        if matches!(tl.variants, AbiVariants::Single { index } if index == variant) {
            return self.layout_id(layouts, ty);
        }
        let layout = tl.for_variant(&cx, variant);
        self.build_layout_variant(layouts, &layout, &cx, &mut vec![ty])
    }

    fn layout_id_inner(
        &mut self,
        layouts: &mut Vec<Layout>,
        ty: Ty<'tcx>,
        active: &mut Vec<Ty<'tcx>>,
    ) -> Result<LayoutId, ProjectError> {
        let cx = LayoutCx::new(self.tcx, TypingEnv::fully_monomorphized());
        let tl = self
            .tcx
            .layout_of(TypingEnv::fully_monomorphized().as_query_input(ty))
            .map_err(|error| ProjectError::Reference(format!("layout of {ty}: {error:?}")))?;
        active.push(ty);
        let built = self.build_layout(layouts, &tl, &cx, active);
        active.pop();
        Ok(Self::store_layout(layouts, built?))
    }

    fn store_layout(layouts: &mut Vec<Layout>, layout: Layout) -> LayoutId {
        if let Some(index) = layouts.iter().position(|existing| *existing == layout) {
            return LayoutId(index.try_into().unwrap_or(u32::MAX));
        }
        layouts.push(layout);
        LayoutId((layouts.len() - 1).try_into().unwrap_or(u32::MAX))
    }

    fn build_layout(
        &mut self,
        layouts: &mut Vec<Layout>,
        tl: &TyAndLayout<'tcx>,
        cx: &LayoutCx<'tcx>,
        active: &mut Vec<Ty<'tcx>>,
    ) -> Result<Layout, ProjectError> {
        let fields = if matches!(*tl.ty.kind(), ty::Dynamic(..)) {
            Fields::Primitive
        } else {
            self.fields_shape(layouts, tl, cx, active)?
        };
        let variants = self.variants_shape(layouts, tl, cx, active)?;
        let repr = repr_of(tl.backend_repr, tl.ty)?;
        let pointee = self.pointee_layout(layouts, tl.ty, active)?;
        Ok(Layout {
            size: tl.size.bytes(),
            align: tl.align.abi.bytes(),
            repr,
            fields,
            variants,
            pointee,
        })
    }

    fn build_direct_layout(
        &mut self,
        layouts: &mut Vec<Layout>,
        tl: &TyAndLayout<'tcx>,
        cx: &LayoutCx<'tcx>,
        active: &mut Vec<Ty<'tcx>>,
    ) -> Result<Layout, ProjectError> {
        let fields = if matches!(*tl.ty.kind(), ty::Dynamic(..)) {
            Fields::Primitive
        } else {
            self.fields_shape(layouts, tl, cx, active)?
        };
        let variants = self.variants_shape(layouts, tl, cx, active)?;
        let repr = repr_of(tl.backend_repr, tl.ty)?;
        Ok(Layout {
            size: tl.size.bytes(),
            align: tl.align.abi.bytes(),
            repr,
            fields,
            variants,
            pointee: None,
        })
    }

    fn store_field_layout(
        &mut self,
        layouts: &mut Vec<Layout>,
        tl: &TyAndLayout<'tcx>,
        cx: &LayoutCx<'tcx>,
        active: &mut Vec<Ty<'tcx>>,
    ) -> Result<LayoutId, ProjectError> {
        let layout = self.build_direct_layout(layouts, tl, cx, active)?;
        Ok(Self::store_layout(layouts, layout))
    }

    fn pointee_layout(
        &mut self,
        layouts: &mut Vec<Layout>,
        ty: Ty<'tcx>,
        active: &mut Vec<Ty<'tcx>>,
    ) -> Result<Option<LayoutId>, ProjectError> {
        match pointee_ty(ty) {
            Some(inner) if active.contains(&inner) => Ok(None),
            Some(inner) => Ok(Some(self.layout_id_inner(layouts, inner, active)?)),
            None => Ok(None),
        }
    }

    fn field_layout(
        &mut self,
        layouts: &mut Vec<Layout>,
        scope: Scope<'_, 'tcx>,
        index: usize,
    ) -> Result<LayoutId, ProjectError> {
        let (tl, cx, active) = scope;
        let field_tl = tl.field(cx, index);
        if active.contains(&field_tl.ty) {
            self.store_field_layout(layouts, &field_tl, cx, active)
        } else {
            self.layout_id_inner(layouts, field_tl.ty, active)
        }
    }

    fn offset_field(
        &mut self,
        layouts: &mut Vec<Layout>,
        scope: Scope<'_, 'tcx>,
        (index, offset): (usize, &rustc_abi::Size),
    ) -> Result<Field, ProjectError> {
        Ok(Field {
            offset: offset.bytes(),
            layout: self.field_layout(layouts, scope, index)?,
        })
    }

    fn offset_fields(
        &mut self,
        layouts: &mut Vec<Layout>,
        scope: Scope<'_, 'tcx>,
        offsets: &[rustc_abi::Size],
    ) -> Result<Vec<Field>, ProjectError> {
        let (tl, cx, active) = scope;
        let mut fields = Vec::with_capacity(offsets.len());
        for (index, offset) in offsets.iter().enumerate() {
            let field = self.offset_field(layouts, (tl, cx, &mut *active), (index, offset))?;
            fields.push(field);
        }
        Ok(fields)
    }

    fn variant_entry(
        &mut self,
        layouts: &mut Vec<Layout>,
        scope: Scope<'_, 'tcx>,
        index: VariantIdx,
    ) -> Result<Variant, ProjectError> {
        let (tl, cx, active) = scope;
        let variant_layout = tl.for_variant(cx, index);
        let layout = self.build_layout_variant(layouts, &variant_layout, cx, active)?;
        let discriminant = tl
            .ty
            .discriminant_for_variant(self.tcx, index)
            .map_or(index.as_u32().into(), |discr| discr.val);
        Ok(Variant {
            layout,
            discriminant,
        })
    }

    fn fields_shape(
        &mut self,
        layouts: &mut Vec<Layout>,
        tl: &TyAndLayout<'tcx>,
        cx: &LayoutCx<'tcx>,
        active: &mut Vec<Ty<'tcx>>,
    ) -> Result<Fields, ProjectError> {
        match &tl.fields {
            FieldsShape::Primitive => Ok(Fields::Primitive),
            FieldsShape::Union(count) => {
                let fields = (0..count.get())
                    .map(|index| self.field_layout(layouts, (tl, cx, &mut *active), index))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Fields::Union(fields))
            }
            FieldsShape::Array { stride, count } => {
                let element = self.array_element(layouts, tl.ty, active)?;
                Ok(Fields::Array {
                    element,
                    stride: stride.bytes(),
                    count: *count,
                })
            }
            FieldsShape::Arbitrary { offsets, .. } => Ok(Fields::Offsets(self.offset_fields(
                layouts,
                (tl, cx, active),
                offsets.raw.as_slice(),
            )?)),
        }
    }

    fn array_element(
        &mut self,
        layouts: &mut Vec<Layout>,
        ty: Ty<'tcx>,
        active: &mut Vec<Ty<'tcx>>,
    ) -> Result<LayoutId, ProjectError> {
        match *ty.kind() {
            ty::Array(element, _) | ty::Slice(element) => {
                self.layout_id_inner(layouts, element, active)
            }
            ty::Str => self.layout_id_inner(layouts, self.tcx.types.u8, active),
            _ => Err(ProjectError::Unsupported("array layout without element")),
        }
    }

    fn variants_shape(
        &mut self,
        layouts: &mut Vec<Layout>,
        tl: &TyAndLayout<'tcx>,
        cx: &LayoutCx<'tcx>,
        active: &mut Vec<Ty<'tcx>>,
    ) -> Result<Variants, ProjectError> {
        match &tl.variants {
            AbiVariants::Empty => Ok(Variants::Empty),
            AbiVariants::Single { index } => {
                let discriminant = tl
                    .ty
                    .discriminant_for_variant(self.tcx, *index)
                    .map_or(0, |discr| discr.val);
                Ok(Variants::Single {
                    index: index.as_u32(),
                    discriminant,
                })
            }
            AbiVariants::Multiple {
                tag,
                tag_encoding: encoding,
                tag_field,
                variants,
            } => {
                let tag_offset = tl.fields.offset(tag_field.index()).bytes();
                let variants = variants
                    .iter_enumerated()
                    .map(|(index, _)| self.variant_entry(layouts, (tl, cx, &mut *active), index))
                    .collect::<Result<Vec<_>, _>>()?;
                Ok(Variants::Multiple {
                    tag: scalar_of(*tag),
                    tag_offset,
                    encoding: tag_encoding(encoding)?,
                    variants,
                })
            }
        }
    }

    fn build_layout_variant(
        &mut self,
        layouts: &mut Vec<Layout>,
        tl: &TyAndLayout<'tcx>,
        cx: &LayoutCx<'tcx>,
        active: &mut Vec<Ty<'tcx>>,
    ) -> Result<LayoutId, ProjectError> {
        let fields = self.fields_shape(layouts, tl, cx, active)?;
        let layout = Layout {
            size: tl.size.bytes(),
            align: tl.align.abi.bytes(),
            repr: repr_of(tl.backend_repr, tl.ty)?,
            fields,
            variants: Variants::Single {
                index: 0,
                discriminant: 0,
            },
            pointee: None,
        };
        Ok(Self::store_layout(layouts, layout))
    }
}
