//! SIMD register groups use aligned memory places, lowest lanes first.

use cranelift_codegen::ir::{ConstantData, InstBuilder, Type, Value};
use instance::constant::{ConstScalar, ConstValue, Constant};
use instance::layout::{Layout, LayoutId, Repr};
use instance::mir::{Operand, Place};
use receipt::capability::capability_for_generate_construct;

use super::super::terminator::CallSite;
use super::super::{memory, place, scalar_value_type, temporary_memory_address};
use super::wide::{MAX_REGISTERS, Shape, reinterpret};
use super::{HANDLERS, Lowered, Lowerer, lane_integer_type, unsupported, x86};

pub(super) fn ensure(condition: bool) -> Lowered<()> {
    if condition {
        Ok(())
    } else {
        Err(unsupported())
    }
}

pub(super) struct Intrinsic<'a> {
    pub(super) args: &'a [Operand],
    pub(super) dest: LayoutId,
}

pub(super) type Handler = fn(&mut Lowerer<'_>, &Intrinsic<'_>) -> Lowered<Val>;

#[derive(Clone, Copy)]
pub(super) enum Val {
    None,
    Scalar(Value),
    Wide(Registers),
}

#[derive(Clone, Copy)]
pub(super) struct Registers {
    values: [Value; MAX_REGISTERS],
    count: usize,
}

impl Registers {
    pub(super) fn new(values: &[Value]) -> Option<Self> {
        let mut registers = [*values.first()?; MAX_REGISTERS];
        registers.get_mut(..values.len())?.copy_from_slice(values);
        Some(Self {
            values: registers,
            count: values.len(),
        })
    }

    pub(super) fn as_slice(&self) -> &[Value] {
        &self.values[..self.count]
    }
}

pub(in crate::lower) fn call(
    lowerer: &mut Lowerer<'_>,
    name: &str,
    site: &CallSite<'_>,
) -> Lowered<()> {
    ensure(lowerer.body.target.triple == "x86_64-unknown-linux-gnu")?;
    let (_, handler) = HANDLERS
        .iter()
        .chain(x86::HANDLERS)
        .find(|(key, _)| *key == name)
        .ok_or_else(unsupported)?;
    let dest = lowerer.place_layout(site.destination)?;
    let intrinsic = Intrinsic {
        args: site.args,
        dest,
    };
    let result = handler(lowerer, &intrinsic)?;
    let Some(target) = site.target else {
        return lowerer.trap();
    };
    write_result(lowerer, site.destination, dest, result)?;
    lowerer.goto(target)
}

fn write_result(
    lowerer: &mut Lowerer<'_>,
    destination: &Place,
    dest: LayoutId,
    result: Val,
) -> Lowered<()> {
    match result {
        Val::None => ensure(lowerer.layout_of(dest)?.size == 0),
        Val::Scalar(value) => place::write_scalar_place(lowerer, destination, value),
        Val::Wide(registers) => {
            let layout = lowerer.layout_of(dest)?;
            let addr = place::expect_memory_place(lowerer, destination)?;
            store_registers(lowerer, addr, shape(layout)?, registers)
        }
    }
}

fn store_registers(
    lowerer: &mut Lowerer<'_>,
    addr: Value,
    shape: Shape,
    registers: Registers,
) -> Lowered<()> {
    ensure(registers.count == shape.count)?;
    for (offset, &register) in (0..).step_by(16).zip(registers.as_slice()) {
        ensure(lowerer.type_of(register) == shape.ty)?;
        lowerer.store_mem(register, addr, offset);
    }
    Ok(())
}

pub(crate) fn register_type(layout: &Layout) -> Lowered<Type> {
    match layout.repr {
        Repr::Scalar(scalar) => scalar_value_type(scalar),
        Repr::Vector { .. } => {
            let shape = shape(layout)?;
            ensure(shape.count == 1)?;
            Ok(shape.ty)
        }
        Repr::ScalarPair(..) | Repr::Memory(_) => Err(unsupported()),
    }
}

pub(in crate::lower) fn check_layout(layout: &Layout) -> Lowered<()> {
    shape(layout).map(drop)
}

pub(super) fn wide_shape(layout: &Layout) -> Lowered<Option<Shape>> {
    let Repr::Vector { .. } = layout.repr else {
        return Ok(None);
    };
    let shape = shape(layout)?;
    Ok((shape.count > 1).then_some(shape))
}

fn shape(layout: &Layout) -> Lowered<Shape> {
    let Repr::Vector { element, count } = layout.repr else {
        return Err(unsupported());
    };
    let lane = scalar_value_type(element)?;
    let bytes = count
        .checked_mul(u64::from(lane.bytes()))
        .ok_or_else(unsupported)?;
    ensure(layout.size == bytes && lane.bits() <= 64)?;
    let registers = register_count(bytes)?;
    let lanes = u32::try_from(count)
        .map_err(|_| unsupported())?
        .min(128 / lane.bits());
    let ty = lane.by(lanes).ok_or_else(unsupported)?;
    Ok(Shape {
        ty,
        count: registers,
    })
}

fn register_count(bytes: u64) -> Lowered<usize> {
    let registers = usize::try_from(bytes.div_ceil(16)).map_err(|_| unsupported())?;
    ensure((1..=MAX_REGISTERS).contains(&registers))?;
    ensure(registers == 1 || bytes.is_multiple_of(16))?;
    Ok(registers)
}

pub(super) fn read_wide(
    lowerer: &mut Lowerer<'_>,
    operand: &Operand,
    expected: Shape,
) -> Lowered<Registers> {
    let id = lowerer.operand_layout(operand)?;
    let layout = lowerer.layout_of(id)?;
    let actual = shape(layout)?;
    ensure(actual.ty == expected.ty && actual.count == expected.count)?;
    match operand {
        Operand::Copy(source) | Operand::Move(source) => {
            let addr = place::expect_memory_place(lowerer, source)?;
            Ok(load_registers(lowerer, addr, actual))
        }
        Operand::Constant(id) => {
            let constant = lowerer.body.constant(*id).ok_or_else(unsupported)?;
            constant_registers(lowerer, layout, actual, &constant.value)
        }
    }
}

fn load_registers(lowerer: &mut Lowerer<'_>, addr: Value, shape: Shape) -> Registers {
    let mut values = [lowerer.load_mem(shape.ty, addr, 0); MAX_REGISTERS];
    for (offset, slot) in (16..).step_by(16).zip(&mut values[1..shape.count]) {
        *slot = lowerer.load_mem(shape.ty, addr, offset);
    }
    Registers {
        values,
        count: shape.count,
    }
}

pub(in crate::lower) fn constant(lowerer: &mut Lowerer<'_>, constant: &Constant) -> Lowered<Value> {
    let layout = lowerer.layout_of(constant.layout)?;
    let shape = shape(layout)?;
    ensure(shape.count == 1)?;
    let registers = constant_registers(lowerer, layout, shape, &constant.value)?;
    Ok(registers.values[0])
}

pub(in crate::lower) fn copy_operand(
    lowerer: &mut Lowerer<'_>,
    addr: Value,
    layout: &Layout,
    operand: &Operand,
) -> Lowered<()> {
    let shape = shape(layout)?;
    if shape.count == 1 {
        let value = lowerer.typed_operand(operand, shape.ty)?;
        lowerer.store_mem(value, addr, 0);
        return Ok(());
    }
    let registers = read_wide(lowerer, operand, shape)?;
    store_registers(lowerer, addr, shape, registers)
}

fn constant_registers(
    lowerer: &mut Lowerer<'_>,
    layout: &Layout,
    shape: Shape,
    value: &ConstValue,
) -> Lowered<Registers> {
    if let ConstValue::Indirect { alloc, offset } = value {
        let addr = temporary_memory_address(lowerer, layout.size, layout.align)?;
        memory::constant::write_indirect_constant(lowerer, addr, *alloc, *offset, layout.size)?;
        return Ok(load_registers(lowerer, addr, shape));
    }
    let (first, second) = constant_words(value, shape.count)?;
    let mut values = [register_constant(lowerer, shape.ty, first)?; MAX_REGISTERS];
    if shape.count > 1 {
        values[1..].fill(register_constant(lowerer, shape.ty, second)?);
    }
    Ok(Registers {
        values,
        count: shape.count,
    })
}

fn constant_words(value: &ConstValue, count: usize) -> Lowered<(u128, u128)> {
    match value {
        ConstValue::Scalar(ConstScalar::Int(bits)) => Ok((*bits, 0)),
        ConstValue::Pair(ConstScalar::Int(a), ConstScalar::Int(b)) if count == 2 => Ok((*a, *b)),
        _ => Err(capability_for_generate_construct("scalar-constant")),
    }
}

fn register_constant(lowerer: &mut Lowerer<'_>, ty: Type, bits: u128) -> Lowered<Value> {
    if ty.bits() == 128 {
        let data = ConstantData::from(&bits.to_le_bytes()[..]);
        let handle = lowerer.builder.func.dfg.constants.insert(data);
        return Ok(lowerer.builder.ins().vconst(ty, handle));
    }
    let integer = lowerer.int_constant(bits, lane_integer_type(ty.bits())?)?;
    Ok(reinterpret(&mut lowerer.builder, integer, ty))
}
