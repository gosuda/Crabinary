//! Aggregate construction and direct or niche enum discriminant access.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlags, Type, Value, types};
use instance::layout::{
    Field, Fields, Layout, LayoutId, Scalar, TagEncoding, Variant, Variants,
};
use instance::mir::{Operand, Place};

use super::place::PlaceRef;
use super::value::{Signedness, mask_bits, to_i64};
use super::{
    Lowered, Lowerer, create_stack_slot, memory, place, scalar_type, scalar_value_type,
    unsupported,
};

const NICHE_CASCADE_LIMIT: u32 = 64;

enum StagedField {
    ZeroSized,
    Scalar(Value),
    Memory { addr: Value, size: u64 },
}

/// Lowers `Rvalue::Aggregate` into `dest`.
pub(super) fn lower_aggregate(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    variant: u32,
    union_field: Option<u32>,
    operands: &[Operand],
) -> Lowered<()> {
    let dest_layout = lowerer.layout_of(dest_id)?;
    if dest_layout.pointee.is_some() {
        return lower_wide_pointer_aggregate(lowerer, dest, dest_id, operands);
    }
    if let PlaceRef::Var(_) = place::resolve_place(lowerer, dest)? {
        return lower_scalar_unit_aggregate(lowerer, dest, dest_id, variant, union_field, operands);
    }
    let dest_addr = place::expect_memory_place(lowerer, dest)?;
    let variant_id = variant_layout_id(dest_id, dest_layout, variant)?;
    write_aggregate_fields(lowerer, dest_addr, variant_id, union_field, operands)?;
    let dest_layout = lowerer.layout_of(dest_id)?;
    write_discriminant_at(lowerer, dest_addr, dest_layout, variant)
}

fn lower_wide_pointer_aggregate(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    operands: &[Operand],
) -> Lowered<()> {
    let dest_layout = lowerer.layout_of(dest_id)?;
    if !place::is_wide_pointer(dest_layout)? {
        return Err(unsupported());
    }
    let [data, metadata] = operands else {
        return Err(unsupported());
    };
    let data_addr = pointer_data_word(lowerer, data)?;
    let meta_val = lowerer.typed_operand(metadata, types::I64)?;
    let dst_addr = place::expect_memory_place(lowerer, dest)?;
    lowerer
        .builder
        .ins()
        .store(MemFlags::new(), data_addr, dst_addr, 0);
    lowerer
        .builder
        .ins()
        .store(MemFlags::new(), meta_val, dst_addr, 8);
    Ok(())
}

fn pointer_data_word(lowerer: &mut Lowerer<'_>, operand: &Operand) -> Lowered<Value> {
    let op_id = lowerer
        .code
        .operand_layout(lowerer.body, operand)
        .ok_or_else(unsupported)?;
    let op_layout = lowerer.layout_of(op_id)?;
    if scalar_type(op_layout)? == Some(types::I64) {
        return lowerer.typed_operand(operand, types::I64);
    }
    if place::is_wide_pointer(op_layout)? {
        return lowerer.wide_pointer_word(operand, 0);
    }
    Err(unsupported())
}

fn lower_scalar_unit_aggregate(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    variant: u32,
    union_field: Option<u32>,
    operands: &[Operand],
) -> Lowered<()> {
    let layout = lowerer.layout_of(dest_id)?;
    if union_field.is_some() || !operands.is_empty() || !matches!(layout.fields, Fields::Primitive)
    {
        return Err(unsupported());
    }
    let Variants::Single {
        index,
        discriminant,
    } = layout.variants
    else {
        return Err(unsupported());
    };
    if index != variant {
        return Err(unsupported());
    }
    let ty = lowerer.layout_type(dest_id)?;
    let imm = to_i64(mask_bits(discriminant, ty.bytes()))?;
    let val = lowerer.builder.ins().iconst(ty, imm);
    place::write_scalar_place(lowerer, dest, val)
}

fn variant_layout_id(id: LayoutId, layout: &Layout, variant: u32) -> Lowered<LayoutId> {
    match &layout.variants {
        Variants::Empty => Err(unsupported()),
        Variants::Single { index, .. } if *index == variant => Ok(id),
        Variants::Single { .. } => Err(unsupported()),
        Variants::Multiple { variants, .. } => {
            let idx = usize::try_from(variant).map_err(|_| unsupported())?;
            variants.get(idx).map(|item| item.layout).ok_or_else(unsupported)
        }
    }
}

fn write_aggregate_fields(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    variant_id: LayoutId,
    union_field: Option<u32>,
    operands: &[Operand],
) -> Lowered<()> {
    let fields = lowerer.layout_of(variant_id)?.fields.clone();
    match (fields, union_field) {
        (Fields::Union(members), Some(index)) => {
            let idx = usize::try_from(index).map_err(|_| unsupported())?;
            let member_id = *members.get(idx).ok_or_else(unsupported)?;
            let [operand] = operands else {
                return Err(unsupported());
            };
            let staged = stage_operand(lowerer, operand, member_id)?;
            write_staged(lowerer, dest_addr, 0, staged)
        }
        (Fields::Offsets(members), None) => {
            write_offset_fields(lowerer, dest_addr, &members, operands)
        }
        (Fields::Array { element, stride, .. }, None) => {
            write_array_fields(lowerer, dest_addr, element, stride, operands)
        }
        (Fields::Primitive, None) if operands.is_empty() => Ok(()),
        _ => Err(unsupported()),
    }
}

fn stage_operand(
    lowerer: &mut Lowerer<'_>,
    operand: &Operand,
    layout_id: LayoutId,
) -> Lowered<StagedField> {
    let layout = lowerer.layout_of(layout_id)?;
    if layout.size == 0 {
        return Ok(StagedField::ZeroSized);
    }
    if let Some(ty) = scalar_type(layout)? {
        let value = lowerer.typed_operand(operand, ty)?;
        return Ok(StagedField::Scalar(value));
    }
    let slot = create_stack_slot(&mut lowerer.builder, layout.size, layout.align)?;
    let addr = lowerer.builder.ins().stack_addr(types::I64, slot, 0);
    memory::copy_operand_to_addr(lowerer, addr, operand, layout_id)?;
    Ok(StagedField::Memory {
        addr,
        size: layout.size,
    })
}

fn write_staged(
    lowerer: &mut Lowerer<'_>,
    base_addr: Value,
    offset: u64,
    staged: StagedField,
) -> Lowered<()> {
    match staged {
        StagedField::ZeroSized => Ok(()),
        StagedField::Scalar(value) => {
            let target = place::add_const_offset(lowerer, base_addr, offset)?;
            lowerer.builder.ins().store(MemFlags::new(), value, target, 0);
            Ok(())
        }
        StagedField::Memory { addr, size } => {
            let target = place::add_const_offset(lowerer, base_addr, offset)?;
            memory::copy_bytes(lowerer, addr, target, size)
        }
    }
}

fn write_offset_fields(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    members: &[Field],
    operands: &[Operand],
) -> Lowered<()> {
    if members.len() != operands.len() {
        return Err(unsupported());
    }
    let mut staged = Vec::with_capacity(members.len());
    for (field, operand) in members.iter().zip(operands) {
        staged.push((field.offset, stage_operand(lowerer, operand, field.layout)?));
    }
    for (offset, item) in staged {
        write_staged(lowerer, dest_addr, offset, item)?;
    }
    Ok(())
}

fn write_array_fields(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    element: LayoutId,
    stride: u64,
    operands: &[Operand],
) -> Lowered<()> {
    let mut staged = Vec::with_capacity(operands.len());
    for operand in operands {
        staged.push(stage_operand(lowerer, operand, element)?);
    }
    for (index, item) in staged.into_iter().enumerate() {
        let idx = u64::try_from(index).map_err(|_| unsupported())?;
        let offset = idx.checked_mul(stride).ok_or_else(unsupported)?;
        write_staged(lowerer, dest_addr, offset, item)?;
    }
    Ok(())
}

/// Lowers `StatementKind::SetDiscriminant`.
pub(super) fn set_discriminant(
    lowerer: &mut Lowerer<'_>,
    target: &Place,
    variant: u32,
) -> Lowered<()> {
    let id = lowerer.code.place_layout(target).ok_or_else(unsupported)?;
    let layout = lowerer.layout_of(id)?.clone();
    if matches!(layout.variants, Variants::Single { index, .. } if index == variant) {
        return Ok(());
    }
    let addr = place::place_addr_state(lowerer, target)?.addr;
    write_discriminant_at(lowerer, addr, &layout, variant)
}

fn write_discriminant_at(
    lowerer: &mut Lowerer<'_>,
    base_addr: Value,
    layout: &Layout,
    variant: u32,
) -> Lowered<()> {
    let Variants::Multiple {
        tag,
        tag_offset,
        encoding,
        variants,
    } = &layout.variants
    else {
        return match layout.variants {
            Variants::Single { index, .. } if index == variant => Ok(()),
            _ => Err(unsupported()),
        };
    };
    let idx = usize::try_from(variant).map_err(|_| unsupported())?;
    let entry = variants.get(idx).ok_or_else(unsupported)?;
    let Some(raw_bits) = encoded_tag_bits(*encoding, variant, entry.discriminant)? else {
        return Ok(());
    };
    let tag_ty = tag_int_type(*tag)?;
    let imm = to_i64(mask_bits(raw_bits, tag_ty.bytes()))?;
    let tag_val = lowerer.builder.ins().iconst(tag_ty, imm);
    let tag_addr = place::add_const_offset(lowerer, base_addr, *tag_offset)?;
    lowerer
        .builder
        .ins()
        .store(MemFlags::new(), tag_val, tag_addr, 0);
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
    let id = lowerer.code.place_layout(target).ok_or_else(unsupported)?;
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
        } => read_multiple_discriminant(
            lowerer,
            target,
            dest_ty,
            tag,
            tag_offset,
            encoding,
            &variants,
        ),
    }
}

fn read_multiple_discriminant(
    lowerer: &mut Lowerer<'_>,
    target: &Place,
    dest_ty: Type,
    tag: Scalar,
    tag_offset: u64,
    encoding: TagEncoding,
    variants: &[Variant],
) -> Lowered<Value> {
    let tag_ty = tag_int_type(tag)?;
    let base_addr = place::place_addr_state(lowerer, target)?.addr;
    let tag_addr = place::add_const_offset(lowerer, base_addr, tag_offset)?;
    let raw_tag = lowerer
        .builder
        .ins()
        .load(tag_ty, MemFlags::new(), tag_addr, 0);
    match encoding {
        TagEncoding::Direct => lowerer.resize_int(raw_tag, dest_ty, tag_signedness(tag)),
        TagEncoding::Niche {
            untagged,
            first,
            last,
            niche_start,
        } => decode_niche_tag(
            lowerer,
            raw_tag,
            tag_ty,
            dest_ty,
            (untagged, first, last),
            niche_start,
            variants,
        ),
    }
}

fn decode_niche_tag(
    lowerer: &mut Lowerer<'_>,
    raw_tag: Value,
    tag_ty: Type,
    dest_ty: Type,
    bounds: (u32, u32, u32),
    niche_start: u128,
    variants: &[Variant],
) -> Lowered<Value> {
    let (untagged, first, last) = bounds;
    let untagged_idx = usize::try_from(untagged).map_err(|_| unsupported())?;
    let untagged_bits = variants
        .get(untagged_idx)
        .ok_or_else(unsupported)?
        .discriminant;
    let untagged_imm = to_i64(mask_bits(untagged_bits, dest_ty.bytes()))?;
    let untagged_val = lowerer.builder.ins().iconst(dest_ty, untagged_imm);
    if first > last {
        return Ok(untagged_val);
    }
    let start_imm = to_i64(mask_bits(niche_start, tag_ty.bytes()))?;
    let start_val = lowerer.builder.ins().iconst(tag_ty, start_imm);
    let relative = lowerer.builder.ins().isub(raw_tag, start_val);
    if niche_uses_index_discriminants(untagged, first, last, variants)? {
        return select_contiguous_niche(
            lowerer,
            relative,
            tag_ty,
            dest_ty,
            first,
            last - first,
            untagged_val,
        );
    }
    cascade_custom_niche(
        lowerer,
        relative,
        tag_ty,
        dest_ty,
        bounds,
        untagged_val,
        variants,
    )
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
    tag_ty: Type,
    dest_ty: Type,
    first: u32,
    span: u32,
    untagged_val: Value,
) -> Lowered<Value> {
    let max_imm = to_i64(mask_bits(u128::from(span), tag_ty.bytes()))?;
    let max_val = lowerer.builder.ins().iconst(tag_ty, max_imm);
    let in_niche =
        lowerer
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThanOrEqual, relative, max_val);
    let rel_dest = lowerer.resize_int(relative, dest_ty, Signedness::Unsigned)?;
    let first_imm = to_i64(mask_bits(u128::from(first), dest_ty.bytes()))?;
    let first_val = lowerer.builder.ins().iconst(dest_ty, first_imm);
    let tagged_val = lowerer.builder.ins().iadd(rel_dest, first_val);
    Ok(lowerer
        .builder
        .ins()
        .select(in_niche, tagged_val, untagged_val))
}

fn cascade_custom_niche(
    lowerer: &mut Lowerer<'_>,
    relative: Value,
    tag_ty: Type,
    dest_ty: Type,
    bounds: (u32, u32, u32),
    mut acc: Value,
    variants: &[Variant],
) -> Lowered<Value> {
    let (untagged, first, last) = bounds;
    if last - first > NICHE_CASCADE_LIMIT {
        return Err(unsupported());
    }
    for index in first..=last {
        if index == untagged {
            continue;
        }
        let pos = usize::try_from(index).map_err(|_| unsupported())?;
        let discr = variants.get(pos).ok_or_else(unsupported)?.discriminant;
        let offset_imm = to_i64(mask_bits(u128::from(index - first), tag_ty.bytes()))?;
        let expected = lowerer.builder.ins().iconst(tag_ty, offset_imm);
        let hit = lowerer.builder.ins().icmp(IntCC::Equal, relative, expected);
        let discr_imm = to_i64(mask_bits(discr, dest_ty.bytes()))?;
        let candidate = lowerer.builder.ins().iconst(dest_ty, discr_imm);
        acc = lowerer.builder.ins().select(hit, candidate, acc);
    }
    Ok(acc)
}
