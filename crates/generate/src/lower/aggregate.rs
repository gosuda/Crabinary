//! Aggregate value construction across wide pointers, unions, structs, arrays and variants.

use cranelift_codegen::ir::{Value, types};
use instance::layout::{Field, Fields, Layout, LayoutId, Variants};
use instance::mir::{Operand, Place};

use super::locals::is_wide_pointer;
use super::place::PlaceRef;
use super::value::mask_bits;
use super::{
    Lowered, Lowerer, bulk, discriminant, memory, place, scalar_type, temporary_memory_address,
    unsupported,
};

#[derive(Clone, Copy)]
pub(super) struct AggregateSpec {
    pub variant: u32,
    pub union_field: Option<u32>,
}

#[derive(Clone, Copy)]
enum StagedField {
    ZeroSized,
    Scalar(Value),
    Memory(Value, u64),
}

/// Lowers `Rvalue::Aggregate` into `dest`.
pub(super) fn lower_aggregate(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    spec: AggregateSpec,
    operands: &[Operand],
) -> Lowered<()> {
    let dest_layout = lowerer.layout_of(dest_id)?;
    if dest_layout.pointee.is_some()
        && let [data, metadata] = operands
    {
        return lower_pointer(lowerer, dest, dest_id, data, metadata);
    }
    if let PlaceRef::Var(_) = place::resolve_place(lowerer, dest)? {
        return lower_scalar_unit_aggregate(lowerer, dest, dest_id, spec, operands);
    }
    write_memory_aggregate(lowerer, dest, dest_id, spec, operands)
}

fn write_memory_aggregate(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    spec: AggregateSpec,
    operands: &[Operand],
) -> Lowered<()> {
    let dest_addr = place::expect_memory_place(lowerer, dest)?;
    let dest_layout = lowerer.layout_of(dest_id)?;
    let vid = variant_layout_id(dest_id, dest_layout, spec.variant)?;
    write_aggregate_fields(lowerer, dest_addr, vid, spec.union_field, operands)?;
    discriminant::write_discriminant_at(lowerer, dest_addr, dest_layout, spec.variant)
}

pub(super) fn lower_pointer(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    data: &Operand,
    metadata: &Operand,
) -> Lowered<()> {
    let data = pointer_data_word(lowerer, data)?;
    let layout = lowerer.layout_of(dest_id)?;
    if scalar_type(layout)? == Some(types::I64) {
        return write_thin_pointer(lowerer, dest, data, metadata);
    }
    if !is_wide_pointer(layout)? {
        return Err(unsupported());
    }
    let meta = lowerer.typed_operand(metadata, types::I64)?;
    memory::write_pair_place(lowerer, dest, (data, meta), (types::I64, types::I64))
}

fn write_thin_pointer(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    data: Value,
    metadata: &Operand,
) -> Lowered<()> {
    let id = lowerer.operand_layout(metadata)?;
    if lowerer.layout_of(id)?.size != 0 {
        return Err(unsupported());
    }
    place::write_scalar_place(lowerer, dest, data)
}

fn pointer_data_word(lowerer: &mut Lowerer<'_>, operand: &Operand) -> Lowered<Value> {
    let op_id = lowerer.operand_layout(operand)?;
    let op_layout = lowerer.layout_of(op_id)?;
    if scalar_type(op_layout)? == Some(types::I64) {
        return lowerer.typed_operand(operand, types::I64);
    }
    if is_wide_pointer(op_layout)? {
        return lowerer.wide_pointer_word(operand, 0);
    }
    Err(unsupported())
}

fn single_unit_discriminant(
    layout: &Layout,
    spec: AggregateSpec,
    operands: &[Operand],
) -> Lowered<u128> {
    if spec.union_field.is_some()
        || !operands.is_empty()
        || !matches!(layout.fields, Fields::Primitive)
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
    if index != spec.variant {
        return Err(unsupported());
    }
    Ok(discriminant)
}

fn lower_scalar_unit_aggregate(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    dest_id: LayoutId,
    spec: AggregateSpec,
    operands: &[Operand],
) -> Lowered<()> {
    let layout = lowerer.layout_of(dest_id)?;
    let discriminant = single_unit_discriminant(layout, spec, operands)?;
    let ty = lowerer.layout_type(dest_id)?;
    let val = lowerer.int_constant(mask_bits(discriminant, ty.bytes()), ty)?;
    place::write_scalar_place(lowerer, dest, val)
}

fn variant_layout_id(id: LayoutId, layout: &Layout, variant: u32) -> Lowered<LayoutId> {
    match &layout.variants {
        Variants::Single { index, .. } if *index == variant => Ok(id),
        Variants::Multiple { variants, .. } => {
            let idx = usize::try_from(variant).map_err(|_| unsupported())?;
            let item = variants.get(idx).ok_or_else(unsupported)?;
            Ok(item.layout)
        }
        Variants::Empty | Variants::Single { .. } => Err(unsupported()),
    }
}

fn write_aggregate_fields(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    variant_id: LayoutId,
    union_field: Option<u32>,
    operands: &[Operand],
) -> Lowered<()> {
    let fields = &lowerer.layout_of(variant_id)?.fields;
    if let Some(index) = union_field {
        let Fields::Union(members) = fields else {
            return Err(unsupported());
        };
        return write_union_field(lowerer, dest_addr, members, index, operands);
    }
    match fields {
        Fields::Offsets(members) => write_offset_fields(lowerer, dest_addr, members, operands),
        Fields::Array {
            element,
            stride,
            count: _,
        } => write_array_fields(lowerer, dest_addr, *element, *stride, operands),
        Fields::Primitive if operands.is_empty() => Ok(()),
        Fields::Primitive | Fields::Union(_) => Err(unsupported()),
    }
}

fn write_union_field(
    lowerer: &mut Lowerer<'_>,
    dest_addr: Value,
    members: &[LayoutId],
    index: u32,
    operands: &[Operand],
) -> Lowered<()> {
    let idx = usize::try_from(index).map_err(|_| unsupported())?;
    let member_id = *members.get(idx).ok_or_else(unsupported)?;
    let [operand] = operands else {
        return Err(unsupported());
    };
    let staged = stage_operand(lowerer, operand, member_id)?;
    write_staged(lowerer, dest_addr, 0, staged)
}

fn stage_operand(
    lowerer: &mut Lowerer<'_>,
    operand: &Operand,
    layout_id: LayoutId,
) -> Lowered<StagedField> {
    let layout = lowerer.layout_of(layout_id)?;
    let size = layout.size;
    let align = layout.align;
    if size == 0 {
        return Ok(StagedField::ZeroSized);
    }
    if let Some(ty) = scalar_type(layout)? {
        let value = lowerer.typed_operand(operand, ty)?;
        return Ok(StagedField::Scalar(value));
    }
    let addr = temporary_memory_address(lowerer, size, align)?;
    memory::copy_operand_to_addr(lowerer, addr, operand, layout_id)?;
    Ok(StagedField::Memory(addr, size))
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
            lowerer.store_mem(value, target, 0);
            Ok(())
        }
        StagedField::Memory(addr, size) => {
            let target = place::add_const_offset(lowerer, base_addr, offset)?;
            bulk::copy_bytes(lowerer, addr, target, size)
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
        let item = stage_operand(lowerer, operand, field.layout)?;
        staged.push((field.offset, item));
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
