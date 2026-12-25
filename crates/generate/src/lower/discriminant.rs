//! Enum discriminant writes and reads across direct and niche tag encodings.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Type, Value};
use instance::layout::{Layout, LayoutId, Scalar, TagEncoding, Variant, Variants};
use instance::mir::Place;

use super::value::{Signedness, mask_bits, to_i64};
use super::{Lowered, Lowerer, place, scalar_value_type, unsupported};

const NICHE_CASCADE_LIMIT: u32 = 64;

#[derive(Clone, Copy)]
struct TagInfo {
    tag: Scalar,
    tag_offset: u64,
    encoding: TagEncoding,
}

#[derive(Clone, Copy)]
struct NicheDecode {
    tag_ty: Type,
    dest_ty: Type,
    untagged: u32,
    first: u32,
    last: u32,
    niche_start: u128,
}

fn is_matching_single(variants: &Variants, target: u32) -> bool {
    match *variants {
        Variants::Single { index, .. } => index == target,
        Variants::Empty | Variants::Multiple { .. } => false,
    }
}

/// Lowers `StatementKind::SetDiscriminant`.
pub(super) fn set_discriminant(
    lowerer: &mut Lowerer<'_>,
    target: &Place,
    variant: u32,
) -> Lowered<()> {
    let id = lowerer.place_layout(target)?;
    let layout = lowerer.layout_of(id)?.clone();
    if is_matching_single(&layout.variants, variant) {
        return Ok(());
    }
    let addr = place::place_addr_state(lowerer, target)?.addr;
    write_discriminant_at(lowerer, addr, &layout, variant)
}

/// Writes the tag of `variant` into an enum value at `base_addr`, if tagged.
pub(super) fn write_discriminant_at(
    lowerer: &mut Lowerer<'_>,
    base_addr: Value,
    layout: &Layout,
    variant: u32,
) -> Lowered<()> {
    match &layout.variants {
        Variants::Multiple {
            tag,
            tag_offset,
            encoding,
            variants,
        } => {
            let info = TagInfo {
                tag: *tag,
                tag_offset: *tag_offset,
                encoding: *encoding,
            };
            write_multiple_tag(lowerer, base_addr, info, variants, variant)
        }
        other if is_matching_single(other, variant) => Ok(()),
        Variants::Empty | Variants::Single { .. } => Err(unsupported()),
    }
}

fn write_multiple_tag(
    lowerer: &mut Lowerer<'_>,
    base_addr: Value,
    info: TagInfo,
    variants: &[Variant],
    variant: u32,
) -> Lowered<()> {
    let idx = usize::try_from(variant).map_err(|_| unsupported())?;
    let entry = variants.get(idx).ok_or_else(unsupported)?;
    let Some(raw_bits) = encoded_tag_bits(info.encoding, variant, entry.discriminant)? else {
        return Ok(());
    };
    let tag_ty = tag_int_type(info.tag)?;
    let imm = to_i64(mask_bits(raw_bits, tag_ty.bytes()))?;
    let tag_val = lowerer.builder.ins().iconst(tag_ty, imm);
    let tag_addr = place::add_const_offset(lowerer, base_addr, info.tag_offset)?;
    lowerer.store_mem(tag_val, tag_addr, 0);
    Ok(())
}

fn encoded_tag_bits(
    encoding: TagEncoding,
    variant: u32,
    discriminant: u128,
) -> Lowered<Option<u128>> {
    match encoding {
        TagEncoding::Direct => Ok(Some(discriminant)),
        TagEncoding::Niche {
            untagged,
            first,
            last,
            niche_start,
        } => {
            if variant == untagged {
                return Ok(None);
            }
            if variant < first || variant > last {
                return Err(unsupported());
            }
            let offset = u128::from(variant - first);
            Ok(Some(niche_start.wrapping_add(offset)))
        }
    }
}

fn tag_int_type(tag: Scalar) -> Lowered<Type> {
    let ty = scalar_value_type(tag)?;
    if !ty.is_int() {
        return Err(unsupported());
    }
    Ok(ty)
}

fn tag_signedness(tag: Scalar) -> Signedness {
    match tag {
        Scalar::Int { signed: true, .. } => Signedness::Signed,
        _ => Signedness::Unsigned,
    }
}

/// Lowers `Rvalue::Discriminant(target)` into an integer `Value` of `dest_id`.
pub(super) fn read_discriminant(
    lowerer: &mut Lowerer<'_>,
    target: &Place,
    dest_id: LayoutId,
) -> Lowered<Value> {
    let dest_ty = lowerer.layout_type(dest_id)?;
    if !dest_ty.is_int() {
        return Err(unsupported());
    }
    let id = lowerer.place_layout(target)?;
    let variants = lowerer.layout_of(id)?.variants.clone();
    match variants {
        Variants::Empty => Ok(lowerer.builder.ins().iconst(dest_ty, 0)),
        Variants::Single { discriminant, .. } => {
            let imm = to_i64(mask_bits(discriminant, dest_ty.bytes()))?;
            Ok(lowerer.builder.ins().iconst(dest_ty, imm))
        }
        Variants::Multiple {
            tag,
            tag_offset,
            encoding,
            variants,
        } => {
            let info = TagInfo {
                tag,
                tag_offset,
                encoding,
            };
            read_multiple_discriminant(lowerer, target, dest_ty, info, &variants)
        }
    }
}

fn read_multiple_discriminant(
    lowerer: &mut Lowerer<'_>,
    target: &Place,
    dest_ty: Type,
    info: TagInfo,
    variants: &[Variant],
) -> Lowered<Value> {
    let tag_ty = tag_int_type(info.tag)?;
    let base_addr = place::place_addr_state(lowerer, target)?.addr;
    let tag_addr = place::add_const_offset(lowerer, base_addr, info.tag_offset)?;
    let raw_tag = lowerer.load_mem(tag_ty, tag_addr, 0);
    match info.encoding {
        TagEncoding::Direct => lowerer.resize_int(raw_tag, dest_ty, tag_signedness(info.tag)),
        TagEncoding::Niche {
            untagged,
            first,
            last,
            niche_start,
        } => {
            let spec = NicheDecode {
                tag_ty,
                dest_ty,
                untagged,
                first,
                last,
                niche_start,
            };
            decode_niche_tag(lowerer, raw_tag, spec, variants)
        }
    }
}

fn decode_niche_tag(
    lowerer: &mut Lowerer<'_>,
    raw_tag: Value,
    spec: NicheDecode,
    variants: &[Variant],
) -> Lowered<Value> {
    let untagged_idx = usize::try_from(spec.untagged).map_err(|_| unsupported())?;
    let untagged_entry = variants.get(untagged_idx).ok_or_else(unsupported)?;
    let untagged_bits = mask_bits(untagged_entry.discriminant, spec.dest_ty.bytes());
    let untagged_imm = to_i64(untagged_bits)?;
    let untagged_val = lowerer.builder.ins().iconst(spec.dest_ty, untagged_imm);
    if spec.first > spec.last {
        return Ok(untagged_val);
    }
    let start_imm = to_i64(mask_bits(spec.niche_start, spec.tag_ty.bytes()))?;
    let start_val = lowerer.builder.ins().iconst(spec.tag_ty, start_imm);
    let relative = lowerer.builder.ins().isub(raw_tag, start_val);
    if niche_uses_index_discriminants(spec.untagged, spec.first, spec.last, variants)? {
        return select_contiguous_niche(lowerer, relative, spec, untagged_val);
    }
    cascade_custom_niche(lowerer, relative, spec, untagged_val, variants)
}

fn niche_uses_index_discriminants(
    untagged: u32,
    first: u32,
    last: u32,
    variants: &[Variant],
) -> Lowered<bool> {
    for index in first..=last {
        if index == untagged {
            continue;
        }
        let pos = usize::try_from(index).map_err(|_| unsupported())?;
        let entry = variants.get(pos).ok_or_else(unsupported)?;
        if entry.discriminant != u128::from(index) {
            return Ok(false);
        }
    }
    Ok(true)
}

fn select_contiguous_niche(
    lowerer: &mut Lowerer<'_>,
    relative: Value,
    spec: NicheDecode,
    fallback: Value,
) -> Lowered<Value> {
    let span = spec.last - spec.first;
    let max_imm = to_i64(mask_bits(u128::from(span), spec.tag_ty.bytes()))?;
    let max_val = lowerer.builder.ins().iconst(spec.tag_ty, max_imm);
    let cc = IntCC::UnsignedLessThanOrEqual;
    let in_niche = lowerer.builder.ins().icmp(cc, relative, max_val);
    let rel_dest = lowerer.resize_int(relative, spec.dest_ty, Signedness::Unsigned)?;
    let first_bits = mask_bits(u128::from(spec.first), spec.dest_ty.bytes());
    let first_imm = to_i64(first_bits)?;
    let first_val = lowerer.builder.ins().iconst(spec.dest_ty, first_imm);
    let tagged = lowerer.builder.ins().iadd(rel_dest, first_val);
    Ok(lowerer.builder.ins().select(in_niche, tagged, fallback))
}

fn cascade_custom_niche(
    lowerer: &mut Lowerer<'_>,
    relative: Value,
    spec: NicheDecode,
    mut acc: Value,
    variants: &[Variant],
) -> Lowered<Value> {
    if spec.last - spec.first > NICHE_CASCADE_LIMIT {
        return Err(unsupported());
    }
    let eq = IntCC::Equal;
    for index in spec.first..=spec.last {
        if index == spec.untagged {
            continue;
        }
        let pos = usize::try_from(index).map_err(|_| unsupported())?;
        let discr = variants.get(pos).ok_or_else(unsupported)?.discriminant;
        let rel_bits = mask_bits(u128::from(index - spec.first), spec.tag_ty.bytes());
        let offset_imm = to_i64(rel_bits)?;
        let expected = lowerer.builder.ins().iconst(spec.tag_ty, offset_imm);
        let hit = lowerer.builder.ins().icmp(eq, relative, expected);
        let discr_imm = to_i64(mask_bits(discr, spec.dest_ty.bytes()))?;
        let candidate = lowerer.builder.ins().iconst(spec.dest_ty, discr_imm);
        acc = lowerer.builder.ins().select(hit, candidate, acc);
    }
    Ok(acc)
}
