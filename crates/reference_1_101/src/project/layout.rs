//! Layout projection from `rustc_abi::TyAndLayout` to [`instance::layout::Layout`].

use instance::layout::{
    Field, Fields, Layout, LayoutId, Repr, Scalar, TagEncoding, Tail, Variant, Variants,
};
use rustc_abi::{
    BackendRepr, FieldsShape, Float, Primitive, Scalar as AbiScalar, TagEncoding as AbiTagEncoding,
    Variants as AbiVariants,
};
use rustc_middle::ty::layout::{LayoutOf, TyAndLayout};
use rustc_middle::ty::{self, Ty};

use super::ProjectionError;
use super::tables::BodyTables;

/// Interns the B5 [`Layout`] of a monomorphic type, erasing all lifetimes first.
pub(super) fn intern_layout<'tcx>(
    tables: &mut BodyTables<'tcx>,
    raw_ty: Ty<'tcx>,
) -> Result<LayoutId, ProjectionError> {
    let ty = tables.tcx.erase_and_anonymize_regions(raw_ty);
    if let Some(existing) = tables.layout_ids.get(&(ty, None)) {
        return Ok(*existing);
    }
    let ty_layout = layout_of(tables, ty)?;
    let id = reserve_slot(tables, (ty, None))?;
    let pointee = project_pointee(tables, &ty_layout)?;
    let repr = project_repr(tables, &ty_layout)?;
    let fields = project_fields(tables, &ty_layout)?;
    let variants = project_variants(tables, ty, &ty_layout)?;
    tables.layouts[id.0 as usize] = Layout {
        size: ty_layout.size.bytes(),
        align: ty_layout.align.bytes(),
        repr,
        fields,
        variants,
        pointee,
    };
    Ok(id)
}

/// Returns the B5 [`LayoutId`] of one variant of a type (itself for single-variant types).
pub(super) fn variant_layout_id<'tcx>(
    tables: &mut BodyTables<'tcx>,
    raw_ty: Ty<'tcx>,
    variant: rustc_abi::VariantIdx,
) -> Result<LayoutId, ProjectionError> {
    let ty = tables.tcx.erase_and_anonymize_regions(raw_ty);
    let base_id = intern_layout(tables, ty)?;
    let ty_layout = layout_of(tables, ty)?;
    if matches!(ty_layout.variants, AbiVariants::Single { index } if index == variant) {
        return Ok(base_id);
    }
    intern_one_variant(tables, ty, &ty_layout, variant)
}

pub(super) fn layout_of<'tcx>(
    tables: &BodyTables<'tcx>,
    ty: Ty<'tcx>,
) -> Result<TyAndLayout<'tcx>, ProjectionError> {
    tables
        .layout_cx
        .spanned_layout_of(ty, rustc_span::DUMMY_SP)
        .map_err(|err| ProjectionError::unknown(format!("layout query failed for {ty}: {err}")))
}

fn reserve_slot<'tcx>(
    tables: &mut BodyTables<'tcx>,
    key: (Ty<'tcx>, Option<u32>),
) -> Result<LayoutId, ProjectionError> {
    let index = u32::try_from(tables.layouts.len())
        .map_err(|_| ProjectionError::unknown("layout table overflow"))?;
    let id = LayoutId(index);
    tables.layouts.push(placeholder_layout());
    tables.layout_ids.insert(key, id);
    Ok(id)
}

fn placeholder_layout() -> Layout {
    Layout {
        size: 0,
        align: 1,
        repr: Repr::Memory(Tail::Sized),
        fields: Fields::Primitive,
        variants: Variants::Empty,
        pointee: None,
    }
}

pub(super) fn pointer_pointee(ty: Ty<'_>) -> Option<Ty<'_>> {
    match *ty.kind() {
        ty::Ref(_, inner, _) | ty::RawPtr(inner, _) => Some(inner),
        ty::Pat(base, _) => pointer_pointee(base),
        _ => None,
    }
}

fn project_pointee<'tcx>(
    tables: &mut BodyTables<'tcx>,
    ty_layout: &TyAndLayout<'tcx>,
) -> Result<Option<LayoutId>, ProjectionError> {
    if let Some(inner) = pointer_pointee(ty_layout.ty).or_else(|| ty_layout.ty.boxed_ty()) {
        return intern_layout(tables, inner).map(Some);
    }
    let ty::Adt(def, _) = *ty_layout.ty.kind() else {
        return Ok(None);
    };
    if def.is_enum() {
        return Ok(None);
    }
    let Some((_, field)) = ty_layout.non_zst_field_ignore_alignment(&tables.layout_cx) else {
        return Ok(None);
    };
    let layout = intern_layout(tables, field.ty)?;
    let index = usize::try_from(layout.0)
        .map_err(|_| ProjectionError::unknown("pointee layout index overflow"))?;
    Ok(tables.layouts[index].pointee)
}

fn project_repr<'tcx>(
    tables: &BodyTables<'tcx>,
    ty_layout: &TyAndLayout<'tcx>,
) -> Result<Repr, ProjectionError> {
    match ty_layout.backend_repr {
        BackendRepr::Memory { sized } => {
            project_tail(tables, ty_layout.ty, sized).map(Repr::Memory)
        }
        BackendRepr::Scalar(scalar) => project_scalar(scalar).map(Repr::Scalar),
        BackendRepr::ScalarPair { a, b, .. } => project_scalar_pair(a, b),
        BackendRepr::SimdVector { element, count } => project_simd_vector(element, count.as_u64()),
        BackendRepr::SimdScalableVector { .. } => Err(ProjectionError::unknown(
            "scalable SIMD vector has no B5 representation",
        )),
    }
}

fn project_scalar_pair(a: AbiScalar, b: AbiScalar) -> Result<Repr, ProjectionError> {
    Ok(Repr::ScalarPair(project_scalar(a)?, project_scalar(b)?))
}

fn project_simd_vector(element: AbiScalar, count: u64) -> Result<Repr, ProjectionError> {
    Ok(Repr::Vector {
        element: project_scalar(element)?,
        count,
    })
}

fn project_tail<'tcx>(
    tables: &BodyTables<'tcx>,
    ty: Ty<'tcx>,
    sized: bool,
) -> Result<Tail, ProjectionError> {
    if sized {
        return Ok(Tail::Sized);
    }
    if let ty::Adt(def, _) = *ty.kind()
        && def.repr().packed()
    {
        return Err(ProjectionError::unknown(
            "packed unsized ADT has no B5 representation",
        ));
    }
    let tail = tables.tcx.struct_tail_for_codegen(ty, tables.typing_env);
    match tail.kind() {
        ty::Slice(_) | ty::Str => Ok(Tail::Slice),
        ty::Dynamic(..) => Ok(Tail::TraitObject),
        other => Err(ProjectionError::unknown(format!(
            "unsupported unsized tail {other:?}"
        ))),
    }
}

pub(super) fn project_scalar(scalar: AbiScalar) -> Result<Scalar, ProjectionError> {
    if scalar.is_bool() {
        return Ok(Scalar::Bool);
    }
    match scalar.primitive() {
        Primitive::Int(integer, signed) => {
            let bits = u16::try_from(integer.size().bits())
                .map_err(|_| ProjectionError::unknown("integer scalar width overflow"))?;
            Ok(Scalar::Int { bits, signed })
        }
        Primitive::Float(float) => project_float_scalar(float),
        Primitive::Pointer(_) => Ok(Scalar::Pointer),
    }
}

fn project_float_scalar(float: Float) -> Result<Scalar, ProjectionError> {
    let bits = match float {
        Float::F16 => 16,
        Float::F32 => 32,
        Float::F64 => 64,
        Float::F128 => 128,
        Float::F16B => {
            return Err(ProjectionError::unknown(
                "bfloat16 has no B5 scalar representation",
            ));
        }
        Float::PpcF128 => {
            return Err(ProjectionError::unknown(
                "powerpc f128 float has no B5 scalar representation",
            ));
        }
    };
    Ok(Scalar::Float { bits })
}

fn project_fields<'tcx>(
    tables: &mut BodyTables<'tcx>,
    ty_layout: &TyAndLayout<'tcx>,
) -> Result<Fields, ProjectionError> {
    if matches!(ty_layout.ty.kind(), ty::Dynamic(..)) {
        return Ok(Fields::Primitive);
    }
    match &ty_layout.fields {
        FieldsShape::Primitive => Ok(Fields::Primitive),
        FieldsShape::Union(count) => project_union_fields(tables, ty_layout, count.get()),
        FieldsShape::Array { stride, count } => {
            let elem_ty = ty_layout.field(&tables.layout_cx, 0).ty;
            let element = intern_layout(tables, elem_ty)?;
            Ok(Fields::Array {
                element,
                stride: stride.bytes(),
                count: *count,
            })
        }
        FieldsShape::Arbitrary { offsets, .. } => {
            project_offset_fields(tables, ty_layout, offsets.len())
        }
    }
}

fn project_union_fields<'tcx>(
    tables: &mut BodyTables<'tcx>,
    ty_layout: &TyAndLayout<'tcx>,
    count: usize,
) -> Result<Fields, ProjectionError> {
    let mut members = Vec::with_capacity(count);
    for index in 0..count {
        let field_ty = ty_layout.field(&tables.layout_cx, index).ty;
        members.push(intern_layout(tables, field_ty)?);
    }
    Ok(Fields::Union(members))
}

fn project_offset_fields<'tcx>(
    tables: &mut BodyTables<'tcx>,
    ty_layout: &TyAndLayout<'tcx>,
    count: usize,
) -> Result<Fields, ProjectionError> {
    let mut members = Vec::with_capacity(count);
    for index in 0..count {
        let field_ty = ty_layout.field(&tables.layout_cx, index).ty;
        let layout = intern_layout(tables, field_ty)?;
        let offset = ty_layout.fields.offset(index).bytes();
        members.push(Field { offset, layout });
    }
    Ok(Fields::Offsets(members))
}

fn project_variants<'tcx>(
    tables: &mut BodyTables<'tcx>,
    ty: Ty<'tcx>,
    ty_layout: &TyAndLayout<'tcx>,
) -> Result<Variants, ProjectionError> {
    match &ty_layout.variants {
        AbiVariants::Empty => Ok(Variants::Empty),
        AbiVariants::Single { index } => Ok(Variants::Single {
            index: index.as_u32(),
            discriminant: discriminant_value(tables, ty, *index),
        }),
        AbiVariants::Multiple {
            tag,
            tag_encoding,
            tag_field,
            variants,
        } => {
            let tag_scalar = project_scalar(*tag)?;
            let tag_offset = ty_layout.fields.offset(tag_field.as_usize()).bytes();
            let encoding = project_tag_encoding(tag_encoding);
            let mut list = Vec::with_capacity(variants.len());
            for variant_idx in variants.indices() {
                let layout = intern_one_variant(tables, ty, ty_layout, variant_idx)?;
                let discriminant = discriminant_value(tables, ty, variant_idx);
                list.push(Variant {
                    layout,
                    discriminant,
                });
            }
            Ok(Variants::Multiple {
                tag: tag_scalar,
                tag_offset,
                encoding,
                variants: list,
            })
        }
    }
}

fn intern_one_variant<'tcx>(
    tables: &mut BodyTables<'tcx>,
    ty: Ty<'tcx>,
    enum_layout: &TyAndLayout<'tcx>,
    variant_idx: rustc_abi::VariantIdx,
) -> Result<LayoutId, ProjectionError> {
    let key = (ty, Some(variant_idx.as_u32()));
    if let Some(existing) = tables.layout_ids.get(&key) {
        return Ok(*existing);
    }
    let id = reserve_slot(tables, key)?;
    let sub = enum_layout.for_variant(&tables.layout_cx, variant_idx);
    let repr = project_repr(tables, &sub)?;
    let fields = project_fields(tables, &sub)?;
    let discriminant = discriminant_value(tables, ty, variant_idx);
    tables.layouts[id.0 as usize] = Layout {
        size: sub.size.bytes(),
        align: sub.align.bytes(),
        repr,
        fields,
        variants: Variants::Single {
            index: variant_idx.as_u32(),
            discriminant,
        },
        pointee: None,
    };
    Ok(id)
}

fn discriminant_value<'tcx>(
    tables: &BodyTables<'tcx>,
    ty: Ty<'tcx>,
    variant: rustc_abi::VariantIdx,
) -> u128 {
    ty.discriminant_for_variant(tables.tcx, variant)
        .map_or(u128::from(variant.as_u32()), |discr| discr.val)
}

fn project_tag_encoding(encoding: &AbiTagEncoding<rustc_abi::VariantIdx>) -> TagEncoding {
    match encoding {
        AbiTagEncoding::Direct => TagEncoding::Direct,
        AbiTagEncoding::Niche {
            untagged_variant,
            niche_variants,
            niche_start,
        } => TagEncoding::Niche {
            untagged: untagged_variant.as_u32(),
            first: niche_variants.start.as_u32(),
            last: niche_variants.last.as_u32(),
            niche_start: *niche_start,
        },
    }
}
