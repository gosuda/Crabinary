use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Type, types};
use instance::layout::{Fields, LayoutId, LayoutTable, Repr, Scalar};
use instance::mir::{BlockId, Operand, Place};
use instance::terminator::{
    ATOMIC_ORDERING_ACQ_REL, ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED,
    ATOMIC_ORDERING_RELEASE, ATOMIC_ORDERING_SEQ_CST,
};

use super::super::{Lowered, Lowerer, memory, scalar_value_type};
use super::atomic;
use super::shape::{constant_address_compatible, scalar_width};

fn valid_cas_ordering(const_args: &[u128]) -> bool {
    matches!(
        const_args,
        [success, failure]
            if [
                ATOMIC_ORDERING_RELAXED,
                ATOMIC_ORDERING_ACQUIRE,
                ATOMIC_ORDERING_RELEASE,
                ATOMIC_ORDERING_ACQ_REL,
                ATOMIC_ORDERING_SEQ_CST,
            ]
            .contains(success)
            && [
                ATOMIC_ORDERING_RELAXED,
                ATOMIC_ORDERING_ACQUIRE,
                ATOMIC_ORDERING_SEQ_CST,
            ]
            .contains(failure)
    )
}

fn cas_type(lowerer: &Lowerer<'_>, type_args: &[LayoutId]) -> Lowered<(Type, LayoutId, Scalar)> {
    let [layout_id] = type_args else {
        return Err(atomic());
    };
    let layout = lowerer.layout_of(*layout_id)?;
    let Repr::Scalar(scalar) = layout.repr else {
        return Err(atomic());
    };
    let Some(width) = scalar_width(scalar) else {
        return Err(atomic());
    };
    if layout.size != width || layout.align != width {
        return Err(atomic());
    }
    scalar_value_type(scalar).map(|ty| (ty, *layout_id, scalar))
}

fn cas_values_compatible(
    lowerer: &Lowerer<'_>,
    type_layout: LayoutId,
    args: &[Operand],
) -> Lowered<bool> {
    let expected = lowerer.operand_layout(&args[1])?;
    let replacement = lowerer.operand_layout(&args[2])?;
    Ok(lowerer.body.layouts.compatible(type_layout, expected)
        && lowerer.body.layouts.compatible(type_layout, replacement))
}

fn success_layout(layouts: &LayoutTable, layout_id: LayoutId, flag: Scalar) -> bool {
    let Some(layout) = layouts.get(layout_id) else {
        return false;
    };
    layout.size == 1 && layout.align == 1 && layout.repr == Repr::Scalar(flag)
}

fn cas_pair_fields_compatible(
    lowerer: &Lowerer<'_>,
    type_layout: LayoutId,
    scalar: Scalar,
    layout: &instance::layout::Layout,
) -> bool {
    let Some(width) = scalar_width(scalar) else {
        return false;
    };
    let Fields::Offsets(fields) = &layout.fields else {
        return false;
    };
    let [first, second] = fields.as_slice() else {
        return false;
    };
    let Repr::ScalarPair(_, flag) = layout.repr else {
        return false;
    };
    first.offset == 0
        && lowerer.body.layouts.compatible(type_layout, first.layout)
        && second.offset == width
        && success_layout(&lowerer.body.layouts, second.layout, flag)
        && layout.size > width
}

fn cas_destination_compatible(
    lowerer: &Lowerer<'_>,
    type_layout: LayoutId,
    scalar: Scalar,
    layout: &instance::layout::Layout,
) -> bool {
    let Repr::ScalarPair(first, second) = layout.repr else {
        return false;
    };
    let boolean = matches!(
        second,
        Scalar::Bool
            | Scalar::Int {
                bits: 8,
                signed: false
            }
    );
    first == scalar && boolean && cas_pair_fields_compatible(lowerer, type_layout, scalar, layout)
}

fn cas_address_compatible(
    lowerer: &Lowerer<'_>,
    operand: &Operand,
    type_layout: LayoutId,
    width: u64,
) -> Lowered<bool> {
    let layout = lowerer.layout_of(lowerer.operand_layout(operand)?)?;
    if !matches!(layout.repr, Repr::Scalar(Scalar::Pointer)) {
        return Ok(false);
    }
    if layout.size != u64::from(types::I64.bytes()) || layout.align != u64::from(types::I64.bytes())
    {
        return Ok(false);
    }
    if !layout
        .pointee
        .is_some_and(|pointee| lowerer.body.layouts.compatible(pointee, type_layout))
    {
        return Ok(false);
    }
    constant_address_compatible(lowerer, operand, width, true)
}

fn operand_unprojected(operand: &Operand) -> bool {
    match operand {
        Operand::Copy(place) | Operand::Move(place) => place.projection.is_empty(),
        Operand::Constant(_) => true,
    }
}

fn cas_shapes_compatible(
    lowerer: &Lowerer<'_>,
    type_layout: LayoutId,
    scalar: Scalar,
    args: &[Operand],
    destination: &Place,
) -> Lowered<bool> {
    if !destination.projection.is_empty() {
        return Ok(false);
    }
    if !args.iter().all(operand_unprojected) {
        return Ok(false);
    }
    let Some(width) = scalar_width(scalar) else {
        return Err(atomic());
    };
    if !cas_address_compatible(lowerer, &args[0], type_layout, width)? {
        return Ok(false);
    }
    let values = cas_values_compatible(lowerer, type_layout, args)?;
    let destination_layout = lowerer.layout_of(lowerer.place_layout(destination)?)?;
    Ok(values && cas_destination_compatible(lowerer, type_layout, scalar, destination_layout))
}

fn cas_shape(const_args: &[u128], args: &[Operand]) -> bool {
    valid_cas_ordering(const_args) && args.len() == 3
}

pub(super) fn atomic_cxchg(
    lowerer: &mut Lowerer<'_>,
    type_args: &[LayoutId],
    const_args: &[u128],
    args: &[Operand],
    destination: &Place,
    target: Option<BlockId>,
) -> Lowered<()> {
    let target = target.ok_or_else(atomic)?;
    if !cas_shape(const_args, args) {
        return Err(atomic());
    }
    let (ty, type_layout, scalar) = cas_type(lowerer, type_args)?;
    if !cas_shapes_compatible(lowerer, type_layout, scalar, args, destination)? {
        return Err(atomic());
    }
    emit_cxchg(lowerer, args, destination, ty)?;
    lowerer.goto(target)
}

fn emit_cxchg(
    lowerer: &mut Lowerer<'_>,
    args: &[Operand],
    destination: &Place,
    ty: Type,
) -> Lowered<()> {
    let address = lowerer.typed_operand(&args[0], types::I64)?;
    let expected = lowerer.typed_operand(&args[1], ty)?;
    let replacement = lowerer.typed_operand(&args[2], ty)?;
    let old = lowerer
        .builder
        .ins()
        .atomic_cas(MemFlagsData::new(), address, expected, replacement);
    let succeeded = lowerer.builder.ins().icmp(IntCC::Equal, old, expected);
    memory::write_pair_place(lowerer, destination, (old, succeeded), (ty, types::I8))
}
