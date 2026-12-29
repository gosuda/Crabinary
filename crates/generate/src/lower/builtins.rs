//! Scalar and memory intrinsics use the same operations and places as MIR.

mod extent;

use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::layout::{Field, Fields, LayoutId, Repr};
use instance::mir::{BinaryOp, Operand, Place};
use instance::terminator::{Callee, UnwindAction};
use receipt::capability::{Capability, capability_for_generate_construct};

use super::terminator::CallSite;
use super::{
    Lowered, Lowerer, bits, compiler_rt, discriminant, float, memory, place, pointer, unsupported,
};

const BINARY: &[(&str, BinaryOp)] = &[
    ("wrapping_add", BinaryOp::Add),
    ("wrapping_sub", BinaryOp::Sub),
    ("wrapping_mul", BinaryOp::Mul),
    ("unchecked_add", BinaryOp::AddUnchecked),
    ("unchecked_sub", BinaryOp::SubUnchecked),
    ("unchecked_mul", BinaryOp::MulUnchecked),
    ("unchecked_div", BinaryOp::Div),
    ("exact_div", BinaryOp::Div),
    ("unchecked_rem", BinaryOp::Rem),
    ("unchecked_shl", BinaryOp::ShlUnchecked),
    ("unchecked_shr", BinaryOp::ShrUnchecked),
    ("add_with_overflow", BinaryOp::AddWithOverflow),
    ("sub_with_overflow", BinaryOp::SubWithOverflow),
    ("mul_with_overflow", BinaryOp::MulWithOverflow),
    ("disjoint_bitor", BinaryOp::BitOr),
    ("three_way_compare", BinaryOp::Cmp),
    ("offset", BinaryOp::Offset),
    ("arith_offset", BinaryOp::Offset),
    ("fadd_fast", BinaryOp::Add),
    ("fsub_fast", BinaryOp::Sub),
    ("fmul_fast", BinaryOp::Mul),
    ("fdiv_fast", BinaryOp::Div),
    ("frem_fast", BinaryOp::Rem),
    ("fadd_algebraic", BinaryOp::Add),
    ("fsub_algebraic", BinaryOp::Sub),
    ("fmul_algebraic", BinaryOp::Mul),
    ("fdiv_algebraic", BinaryOp::Div),
    ("frem_algebraic", BinaryOp::Rem),
];

pub(super) fn arithmetic() -> Capability {
    capability_for_generate_construct("arithmetic")
}

pub(super) fn call(
    lowerer: &mut Lowerer<'_>,
    callee: &Callee,
    unwind: UnwindAction,
    site: &CallSite<'_>,
) -> Lowered<()> {
    let Callee::Intrinsic {
        name, type_args, ..
    } = callee
    else {
        return Err(unsupported());
    };
    if matches!(name.as_str(), "abort" | "unreachable") && site.target.is_none() {
        return lowerer.trap();
    }
    if unwind != UnwindAction::Unreachable && !lowerer.supports_unwind {
        return Err(capability_for_generate_construct("unwind"));
    }
    let target = site.target.ok_or_else(unsupported)?;
    emit(lowerer, name, type_args, site)?;
    lowerer.goto(target)
}

fn emit(
    lowerer: &mut Lowerer<'_>,
    name: &str,
    type_args: &[LayoutId],
    site: &CallSite<'_>,
) -> Lowered<()> {
    if let Some((_, op)) = BINARY.iter().find(|(key, _)| *key == name) {
        return binary(lowerer, *op, site);
    }
    match (name, site.args) {
        ("black_box" | "likely" | "unlikely", [value]) => copy(lowerer, site.destination, value),
        ("select_unpredictable", [cond, a, b]) => select(lowerer, site.destination, [cond, a, b]),
        ("transmute_unchecked", [value]) => {
            let id = lowerer.place_layout(site.destination)?;
            memory::transmute_assign(lowerer, site.destination, value, id)
        }
        ("assume" | "forget", [_])
        | ("assert_inhabited" | "assert_zero_valid" | "cold_path", [])
        | (
            "prefetch_read_data"
            | "prefetch_write_data"
            | "prefetch_read_instruction"
            | "prefetch_write_instruction",
            [_, ..],
        ) => unit(lowerer, site.destination),
        _ => scalar_or_memory(lowerer, name, type_args, site),
    }
}

fn scalar_or_memory(
    lowerer: &mut Lowerer<'_>,
    name: &str,
    type_args: &[LayoutId],
    site: &CallSite<'_>,
) -> Lowered<()> {
    let result = match (name, site.args) {
        ("is_val_statically_known", [_]) => lowerer.builder.ins().iconst(types::I8, 0),
        ("size_of" | "align_of" | "size_of_val" | "align_of_val", _) => {
            extent::measure(lowerer, name, type_args, site.args)?
        }
        ("discriminant_value", [reference]) => {
            let dest = lowerer.place_layout(site.destination)?;
            discriminant_value(lowerer, reference, dest)?
        }
        _ => return dispatch(lowerer, name, site),
    };
    place::write_scalar_place(lowerer, site.destination, result)
}

fn dispatch(lowerer: &mut Lowerer<'_>, name: &str, site: &CallSite<'_>) -> Lowered<()> {
    let handler = bits::HANDLERS
        .iter()
        .chain(float::HANDLERS)
        .find(|(key, _)| *key == name);
    if let Some((_, handler)) = handler {
        let value = handler(lowerer, site.args)?;
        return place::write_scalar_place(lowerer, site.destination, value);
    }
    pointer::call(lowerer, name, site)
}

pub(super) type Handler = fn(&mut Lowerer<'_>, &[Operand]) -> Lowered<Value>;

pub(super) fn unit(lowerer: &Lowerer<'_>, dest: &Place) -> Lowered<()> {
    if lowerer.layout_of(lowerer.place_layout(dest)?)?.size != 0 {
        return Err(unsupported());
    }
    Ok(())
}

fn binary(lowerer: &mut Lowerer<'_>, op: BinaryOp, site: &CallSite<'_>) -> Lowered<()> {
    let [left, right] = site.args else {
        return Err(arithmetic());
    };
    if matches!(
        op,
        BinaryOp::AddWithOverflow | BinaryOp::SubWithOverflow | BinaryOp::MulWithOverflow
    ) {
        return overflow(lowerer, op, [left, right], site.destination);
    }
    let value = lowerer.binary(op, left, right)?;
    place::write_scalar_place(lowerer, site.destination, value)
}

fn overflow(
    lowerer: &mut Lowerer<'_>,
    op: BinaryOp,
    [left, right]: [&Operand; 2],
    dest: &Place,
) -> Lowered<()> {
    let id = lowerer.place_layout(dest)?;
    let layout = lowerer.layout_of(id)?;
    let Fields::Offsets(fields) = &layout.fields else {
        return Err(arithmetic());
    };
    let [value, flag] = fields.as_slice() else {
        return Err(arithmetic());
    };
    if !overflow_fields(lowerer, layout.size, [value, flag], left)? {
        return Err(arithmetic());
    }
    let addr = place::expect_memory_place(lowerer, dest)?;
    lowerer.overflow_binary(addr, id, op, left, right)
}

fn overflow_fields(
    lowerer: &Lowerer<'_>,
    size: u64,
    [value, flag]: [&Field; 2],
    left: &Operand,
) -> Lowered<bool> {
    let lhs = lowerer.operand_layout(left)?;
    let width = u64::from(lowerer.layout_type(value.layout)?.bytes());
    let flag_ty = lowerer.layout_type(flag.layout)?;
    Ok(lowerer.body.layouts.compatible(value.layout, lhs)
        && flag_ty == types::I8
        && value
            .offset
            .checked_add(width)
            .is_some_and(|end| end <= size && (flag.offset < value.offset || flag.offset >= end))
        && flag.offset < size)
}

fn copy(lowerer: &mut Lowerer<'_>, dest: &Place, operand: &Operand) -> Lowered<()> {
    let id = lowerer.place_layout(dest)?;
    if !lowerer
        .body
        .layouts
        .compatible(id, lowerer.operand_layout(operand)?)
    {
        return Err(unsupported());
    }
    let layout = lowerer.layout_of(id)?;
    if layout.size == 0 {
        return Ok(());
    }
    if matches!(layout.repr, Repr::Scalar(_)) {
        let value = lowerer.operand(operand)?;
        return place::write_scalar_place(lowerer, dest, value);
    }
    let addr = place::expect_memory_place(lowerer, dest)?;
    memory::copy_operand_to_addr(lowerer, addr, operand, id)
}

fn select(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    [condition, first, second]: [&Operand; 3],
) -> Lowered<()> {
    let cond = lowerer.typed_operand(condition, types::I8)?;
    let id = lowerer.place_layout(dest)?;
    if let Some(ty) = super::scalar_type(lowerer.layout_of(id)?)? {
        let a = lowerer.typed_operand(first, ty)?;
        let b = lowerer.typed_operand(second, ty)?;
        let value = lowerer.builder.ins().select(cond, a, b);
        return place::write_scalar_place(lowerer, dest, value);
    }
    select_memory(lowerer, dest, cond, [first, second])
}

fn select_memory(
    lowerer: &mut Lowerer<'_>,
    dest: &Place,
    cond: Value,
    [first, second]: [&Operand; 2],
) -> Lowered<()> {
    let yes = lowerer.builder.create_block();
    let no = lowerer.builder.create_block();
    let done = lowerer.builder.create_block();
    lowerer.builder.ins().brif(cond, yes, &[], no, &[]);
    lowerer.builder.switch_to_block(yes);
    copy(lowerer, dest, first)?;
    lowerer.builder.ins().jump(done, &[]);
    lowerer.builder.switch_to_block(no);
    copy(lowerer, dest, second)?;
    lowerer.builder.ins().jump(done, &[]);
    lowerer.builder.switch_to_block(done);
    Ok(())
}

fn discriminant_value(
    lowerer: &mut Lowerer<'_>,
    reference: &Operand,
    dest: LayoutId,
) -> Lowered<Value> {
    let id = lowerer.operand_layout(reference)?;
    let layout = lowerer.layout_of(id)?;
    let pointee = layout.pointee.ok_or_else(unsupported)?;
    let addr = if super::locals::is_wide_pointer(layout)? {
        lowerer.wide_pointer_word(reference, 0)?
    } else {
        lowerer.typed_operand(reference, types::I64)?
    };
    discriminant::discriminant_at(lowerer, addr, pointee, dest)
}

pub(super) fn runtime<const N: usize>(
    lowerer: &mut Lowerer<'_>,
    name: &str,
    args: [Value; N],
    returned: Type,
) -> Lowered<Value> {
    let index = compiler_rt::runtime_index(name).ok_or_else(unsupported)?;
    let params = args.map(|value| lowerer.type_of(value));
    let function = lowerer.compiler_rt_function(index, &params, returned);
    let call = lowerer.builder.ins().call(function, &args);
    lowerer
        .builder
        .inst_results(call)
        .first()
        .copied()
        .ok_or_else(unsupported)
}
