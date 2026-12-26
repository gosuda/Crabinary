//! Vectors held in one register or in the two to four 128-bit registers of a wide vector.

use cranelift_codegen::ir::{Endianness, InstBuilder, MemFlagsData, Type, Value, types};
use cranelift_frontend::FunctionBuilder;

use super::super::intrinsic::Intrinsic;
use super::super::memory::{Val, Wide};
use super::super::types::wide_registers;
use super::{Lowered, Lowerer, ensure, lane_integer_type, unsupported};

/// The most registers one vector occupies.
pub(super) const MAX_REGISTERS: usize = 4;

/// The registers of one vector, lower lanes first.
pub(super) type Registers = Wide<Value>;

/// The register type and count of a wide vector.
#[derive(Clone, Copy)]
pub(super) struct Shape {
    pub(super) ty: Type,
    pub(super) count: usize,
}

#[derive(Clone, Copy)]
pub(super) struct Lane {
    pub(super) register: Value,
    pub(super) index: u8,
    position: usize,
}

/// The value of a vector held in `registers`.
pub(super) fn vector_value(registers: &[Value]) -> Lowered<Val> {
    if let [register] = registers {
        return Ok(Val::Scalar(*register));
    }
    Wide::new(registers).map(Val::Wide).ok_or_else(unsupported)
}

/// The register of the lowest lanes. Every vector holds at least one register.
pub(super) fn first_register(vector: Registers) -> Value {
    vector.as_slice()[0]
}

/// The vector with the register that holds `lane` replaced.
pub(super) fn replaced(vector: Registers, lane: Lane, register: Value) -> Lowered<Val> {
    let values = vector.as_slice();
    let mut updated = [register; MAX_REGISTERS];
    updated[..values.len()].copy_from_slice(values);
    updated[lane.position] = register;
    vector_value(&updated[..values.len()])
}

/// Reinterprets a value as another type of the same width.
pub(super) fn reinterpret(builder: &mut FunctionBuilder<'_>, value: Value, ty: Type) -> Value {
    if builder.func.dfg.value_type(value) == ty {
        value
    } else {
        let flags = MemFlagsData::new().with_endianness(Endianness::Little);
        builder.ins().bitcast(ty, flags, value)
    }
}

/// Where one lane sits in the integer that has the width of its register.
struct LaneBits {
    register: Type,
    lane: Type,
    offset: i64,
}

fn lane_bits(register: Type, index: u8) -> Lowered<LaneBits> {
    Ok(LaneBits {
        register: lane_integer_type(register.bits())?,
        lane: lane_integer_type(register.lane_bits())?,
        offset: i64::from(register.lane_bits()) * i64::from(index),
    })
}

/// Reads lane `index` of one register. The x64 backend has `extractlane` and
/// `insertlane` for 128-bit vectors only, so a narrower register is accessed
/// through the integer of its width.
pub(super) fn read_lane(
    builder: &mut FunctionBuilder<'_>,
    register: Value,
    index: u8,
) -> Lowered<Value> {
    let ty = builder.func.dfg.value_type(register);
    if ty.bits() == 128 {
        return Ok(builder.ins().extractlane(register, index));
    }
    let bits = lane_bits(ty, index)?;
    let whole = reinterpret(builder, register, bits.register);
    let shifted = builder.ins().ushr_imm_u(whole, bits.offset);
    let low = builder.ins().ireduce(bits.lane, shifted);
    Ok(reinterpret(builder, low, ty.lane_type()))
}

/// One register with lane `index` set to `value`, which has the lane type.
pub(super) fn write_lane(
    builder: &mut FunctionBuilder<'_>,
    register: Value,
    value: Value,
    index: u8,
) -> Lowered<Value> {
    let ty = builder.func.dfg.value_type(register);
    if ty.bits() == 128 {
        return Ok(builder.ins().insertlane(register, value, index));
    }
    let bits = lane_bits(ty, index)?;
    let whole = reinterpret(builder, register, bits.register);
    let mask = ((1i64 << bits.lane.bits()) - 1) << bits.offset;
    let cleared = builder.ins().band_imm_u(whole, !mask);
    let integer = reinterpret(builder, value, bits.lane);
    let extended = builder.ins().uextend(bits.register, integer);
    let placed = builder.ins().ishl_imm_u(extended, bits.offset);
    let merged = builder.ins().bor(cleared, placed);
    Ok(reinterpret(builder, merged, ty))
}

/// What `shuffle` of two `i8x16` values by `mask` gives: byte `i` of the result
/// is the byte that mask byte `i` names, counted through `left` and then
/// `right`, so below 32. Moved lane by lane: without SSSE3, which the baseline
/// target lacks, Cranelift lowers a general `shuffle` to a libcall that no
/// object here provides.
pub(super) fn permute_bytes(
    builder: &mut FunctionBuilder<'_>,
    [left, right]: [Value; 2],
    mask: u128,
) -> Lowered<Value> {
    let zero_lane = builder.ins().iconst(types::I8, 0);
    let zero = builder.ins().splat(types::I8X16, zero_lane);
    (0u8..)
        .zip(mask.to_le_bytes())
        .try_fold(zero, |moved, (to, from)| {
            let source = if from < 16 { left } else { right };
            let byte = read_lane(builder, source, from % 16)?;
            write_lane(builder, moved, byte, to)
        })
}

impl Lowerer<'_> {
    pub(super) fn dest_shape(&self, call: &Intrinsic<'_>) -> Lowered<Option<Shape>> {
        Ok(wide_registers(self.layout(call.dest)?).map(shape))
    }

    pub(super) fn argument_shape(
        &self,
        call: &Intrinsic<'_>,
        index: usize,
    ) -> Lowered<Option<Shape>> {
        let operand = call.args.get(index).ok_or_else(unsupported)?;
        let id = self.operand_layout(operand)?;
        Ok(wide_registers(self.layout(id)?).map(shape))
    }

    /// The shape of the first argument of an operation whose destination has the
    /// shape `dest` and as many registers as its operands.
    pub(super) fn source_shape(
        &self,
        call: &Intrinsic<'_>,
        dest: Option<Shape>,
    ) -> Lowered<Option<Shape>> {
        let Some(dest) = dest else {
            return Ok(None);
        };
        let source = self.argument_shape(call, 0)?.ok_or_else(unsupported)?;
        ensure(source.count == dest.count)?;
        Ok(Some(source))
    }

    pub(super) fn registers(
        &mut self,
        call: &Intrinsic<'_>,
        index: usize,
        shape: Option<Shape>,
    ) -> Lowered<Registers> {
        let Some(shape) = shape else {
            let register = self.vector_argument(call, index)?;
            return Wide::new(&[register]).ok_or_else(unsupported);
        };
        let registers = self
            .argument_value(call, index)?
            .wide(crate::lower::intrinsic::operand_capability(call.name))?;
        let values = registers.as_slice();
        ensure(
            values.len() == shape.count
                && values.iter().all(|value| self.type_of(*value) == shape.ty),
        )?;
        Ok(registers)
    }

    /// Applies `op` to the registers of every argument, position by position.
    pub(super) fn per_register<const N: usize>(
        &mut self,
        arguments: [Registers; N],
        mut op: impl FnMut(&mut Self, [Value; N]) -> Lowered<Value>,
    ) -> Lowered<Val> {
        let count = arguments[0].as_slice().len();
        ensure(arguments.iter().all(|a| a.as_slice().len() == count))?;
        let lowest = arguments.map(first_register);
        if self.type_of(lowest[0]).bits() < 128 {
            return self.per_lane(lowest, op).map(Val::Scalar);
        }
        let first = op(self, lowest)?;
        let mut results = [first; MAX_REGISTERS];
        for (position, result) in results.iter_mut().enumerate().take(count).skip(1) {
            *result = op(self, arguments.map(|a| a.as_slice()[position]))?;
        }
        vector_value(&results[..count])
    }

    /// A register of type `ty` with every lane set to `value`. The x64 backend
    /// splats into 128-bit registers only, so a narrower one is written lane by
    /// lane.
    pub(super) fn splat_register(&mut self, ty: Type, value: Value) -> Lowered<Value> {
        if ty.bits() == 128 {
            return Ok(self.builder.ins().splat(ty, value));
        }
        let lanes = u8::try_from(ty.lane_count()).map_err(|_| unsupported())?;
        let zero = self.zero_vector(ty.lane_type(), ty.lane_count())?;
        (0..lanes).try_fold(zero, |vector, index| {
            write_lane(&mut self.builder, vector, value, index)
        })
    }

    /// Applies `op` to the scalar lanes of registers narrower than 128 bits,
    /// for which the x64 backend selects few vector instructions. The result
    /// vector has the scalar type `op` returns as its lane type.
    fn per_lane<const N: usize>(
        &mut self,
        vectors: [Value; N],
        mut op: impl FnMut(&mut Self, [Value; N]) -> Lowered<Value>,
    ) -> Lowered<Value> {
        let lanes = self.type_of(vectors[0]).lane_count();
        ensure(
            vectors
                .iter()
                .all(|v| self.type_of(*v).lane_count() == lanes),
        )?;
        let count = u8::try_from(lanes).map_err(|_| unsupported())?;
        let first = self.at_lane(vectors, 0, &mut op)?;
        let zero = self.zero_vector(self.type_of(first), lanes)?;
        let mut result = write_lane(&mut self.builder, zero, first, 0)?;
        for index in 1..count {
            let lane = self.at_lane(vectors, index, &mut op)?;
            result = write_lane(&mut self.builder, result, lane, index)?;
        }
        Ok(result)
    }

    fn at_lane<const N: usize>(
        &mut self,
        mut vectors: [Value; N],
        index: u8,
        op: &mut impl FnMut(&mut Self, [Value; N]) -> Lowered<Value>,
    ) -> Lowered<Value> {
        for vector in &mut vectors {
            *vector = read_lane(&mut self.builder, *vector, index)?;
        }
        op(self, vectors)
    }

    fn zero_vector(&mut self, lane: Type, lanes: u32) -> Lowered<Value> {
        let ty = lane.by(lanes).ok_or_else(unsupported)?;
        let bits = lane_integer_type(ty.bits())?;
        let zero = self.builder.ins().iconst(bits, 0);
        Ok(reinterpret(&mut self.builder, zero, ty))
    }

    pub(super) fn lane_count(&self, vector: Registers) -> u32 {
        let registers = vector.as_slice();
        registers
            .iter()
            .map(|register| self.type_of(*register).lane_count())
            .sum()
    }

    /// The register and the lane within it of one lane of the whole vector.
    pub(super) fn locate(&self, vector: Registers, index: u32) -> Lowered<Lane> {
        let registers = vector.as_slice();
        let count = self.type_of(first_register(vector)).lane_count();
        let position = usize::try_from(index / count).map_err(|_| unsupported())?;
        let register = *registers.get(position).ok_or_else(unsupported)?;
        let index = u8::try_from(index % count).map_err(|_| unsupported())?;
        Ok(Lane {
            register,
            index,
            position,
        })
    }
}

fn shape((types, count): ([Type; MAX_REGISTERS], u8)) -> Shape {
    Shape {
        ty: types[0],
        count: usize::from(count),
    }
}

#[cfg(test)]
mod tests;
