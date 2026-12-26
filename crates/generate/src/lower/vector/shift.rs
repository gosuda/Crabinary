//! Vector shifts, by one amount for a uniform constant count and lane by lane otherwise.

use cranelift_codegen::ir::{InstBuilder, Type, Value};
use instance::layout::{Repr, Scalar};
use instance::mir::Operand;

use super::super::intrinsic::Intrinsic;
use super::super::memory::Val;
use super::{
    LaneSign, Lowered, Lowerer, Registers, ensure, first_register, lane_integer_type, read_lane,
    register_type, unsupported, write_lane,
};

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum ShiftKind {
    Left,
    Right,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum ShiftInstr {
    Ishl,
    Sshr,
    Ushr,
}

fn shift_instruction(kind: ShiftKind, sign: LaneSign) -> ShiftInstr {
    match (kind, sign) {
        (ShiftKind::Left, _) => ShiftInstr::Ishl,
        (ShiftKind::Right, LaneSign::Signed) => ShiftInstr::Sshr,
        (ShiftKind::Right, LaneSign::Unsigned) => ShiftInstr::Ushr,
    }
}

fn uniform_lane_value(bytes: &[u8], lane_bytes: usize) -> Option<u64> {
    if lane_bytes == 0 || lane_bytes > 8 || bytes.is_empty() {
        return None;
    }
    if !bytes.len().is_multiple_of(lane_bytes) {
        return None;
    }
    let mut lanes = bytes.chunks_exact(lane_bytes);
    let first = decode_lane(lanes.next()?);
    lanes
        .all(|lane| decode_lane(lane) == first)
        .then_some(first)
}

fn decode_lane(bytes: &[u8]) -> u64 {
    bytes
        .iter()
        .enumerate()
        .fold(0u64, |value, (offset, byte)| {
            value | u64::from(*byte) << (offset * 8)
        })
}

impl Lowerer<'_> {
    pub(super) fn shift_left(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        self.shift_lanes(call, ShiftKind::Left)
    }

    pub(super) fn shift_right(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        self.shift_lanes(call, ShiftKind::Right)
    }

    fn shift_lanes(&mut self, call: &Intrinsic<'_>, kind: ShiftKind) -> Lowered<Val> {
        let shape = self.dest_shape(call)?;
        let value = self.registers(call, 0, shape)?;
        let ty = self.shift_type(call, shape.is_some(), value)?;
        let lane_ty = lane_integer_type(ty.lane_type().bits())?;
        let sign = self.value_sign(call)?;
        let Ok(count) = self.uniform_shift_count(call, self.lane_count(value)) else {
            let counts = self.registers(call, 1, shape)?;
            return self.shift_each_lane(kind, sign, [value, counts]);
        };
        let amount = self.iconst(lane_ty, count);
        self.per_register([value], |lowerer, [value]| {
            Ok(lowerer.shifted(kind, sign, value, amount))
        })
    }

    /// Shifts every lane of the value by the same lane of the count.
    pub(super) fn shift_each_lane(
        &mut self,
        kind: ShiftKind,
        sign: LaneSign,
        operands: [Registers; 2],
    ) -> Lowered<Val> {
        self.per_register(operands, |lowerer, [value, count]| {
            lowerer.shift_register(kind, sign, value, count)
        })
    }

    /// One register, or the single lane that `per_register` takes out of a
    /// register narrower than 128 bits. The x64 backend shifts a vector by one
    /// amount only, so a register is rebuilt from its scalar lanes.
    fn shift_register(
        &mut self,
        kind: ShiftKind,
        sign: LaneSign,
        value: Value,
        count: Value,
    ) -> Lowered<Value> {
        let ty = self.type_of(value);
        ensure(self.type_of(count) == ty)?;
        if !ty.is_vector() {
            return Ok(self.shifted_modulo_width(kind, sign, value, count));
        }
        let lanes = u8::try_from(ty.lane_count()).map_err(|_| unsupported())?;
        let zero = self.iconst(ty.lane_type(), 0);
        let empty = self.splat_register(ty, zero)?;
        (0..lanes).try_fold(empty, |result, lane| {
            let value = read_lane(&mut self.builder, value, lane)?;
            let count = read_lane(&mut self.builder, count, lane)?;
            let shifted = self.shifted_modulo_width(kind, sign, value, count);
            write_lane(&mut self.builder, result, shifted, lane)
        })
    }

    /// A scalar shift by the count modulo the width of the value, as Rust's
    /// wrapping shifts take it.
    fn shifted_modulo_width(
        &mut self,
        kind: ShiftKind,
        sign: LaneSign,
        value: Value,
        count: Value,
    ) -> Value {
        let mask = i64::from(self.type_of(value).bits() - 1);
        let amount = self.builder.ins().band_imm_u(count, mask);
        self.shifted(kind, sign, value, amount)
    }

    fn shift_type(&self, call: &Intrinsic<'_>, wide: bool, value: Registers) -> Lowered<Type> {
        let ty = self.type_of(first_register(value));
        ensure(ty.is_vector() && ty.bits() <= 128 && ty.lane_type().is_int())?;
        if !wide {
            ensure(register_type(self.layout(call.dest)?)? == ty)?;
        }
        Ok(ty)
    }

    fn value_sign(&self, call: &Intrinsic<'_>) -> Lowered<LaneSign> {
        let operand = call.args.first().ok_or_else(unsupported)?;
        let id = self.operand_layout(operand)?;
        match &self.layout(id)?.repr {
            Repr::Vector {
                element: Scalar::Int { signed, .. },
                ..
            } => Ok(if *signed {
                LaneSign::Signed
            } else {
                LaneSign::Unsigned
            }),
            _ => Err(unsupported()),
        }
    }

    fn shifted(&mut self, kind: ShiftKind, sign: LaneSign, value: Value, amount: Value) -> Value {
        match shift_instruction(kind, sign) {
            ShiftInstr::Ishl => self.builder.ins().ishl(value, amount),
            ShiftInstr::Sshr => self.builder.ins().sshr(value, amount),
            ShiftInstr::Ushr => self.builder.ins().ushr(value, amount),
        }
    }

    fn uniform_shift_count(&self, call: &Intrinsic<'_>, lanes: u32) -> Lowered<u64> {
        let operand = call.args.get(1).ok_or_else(unsupported)?;
        let Operand::Constant(id) = operand else {
            return Err(unsupported());
        };
        let constant = self.body.constant(*id).ok_or_else(unsupported)?;
        let layout = self.layout(constant.layout)?;
        let Repr::Vector { element, count } = layout.repr else {
            return Err(unsupported());
        };
        ensure(count == u64::from(lanes))?;
        let Scalar::Int { bits, .. } = element else {
            return Err(unsupported());
        };
        ensure(matches!(bits, 8 | 16 | 32 | 64))?;
        let lane_bytes = (bits / 8) as usize;
        let bytes = self.shuffle_index_bytes(constant, lanes as usize * lane_bytes)?;
        uniform_lane_value(&bytes, lane_bytes).ok_or_else(unsupported)
    }
}

#[cfg(test)]
mod tests {
    use super::{LaneSign, ShiftInstr, ShiftKind, shift_instruction, uniform_lane_value};

    fn check_uniform(bytes: &[u8], lane_bytes: usize, expected: Option<u64>) {
        assert_eq!(uniform_lane_value(bytes, lane_bytes), expected);
    }

    fn check_instruction(kind: ShiftKind, sign: LaneSign, expected: ShiftInstr) {
        assert_eq!(shift_instruction(kind, sign), expected);
    }

    #[test]
    fn uniform_i32_lanes() {
        check_uniform(
            &[3, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0, 3, 0, 0, 0],
            4,
            Some(3),
        );
    }

    #[test]
    fn uniform_i8_lanes() {
        check_uniform(&[7, 7, 7, 7], 1, Some(7));
    }

    #[test]
    fn uniform_i16_lanes() {
        check_uniform(&[0x34, 0x12, 0x34, 0x12], 2, Some(0x1234));
    }

    #[test]
    fn nonuniform_lanes() {
        check_uniform(&[3, 0, 0, 0, 4, 0, 0, 0], 4, None);
    }

    #[test]
    fn empty_bytes() {
        check_uniform(&[], 4, None);
    }

    #[test]
    fn truncated_lane() {
        check_uniform(&[3, 0, 0], 4, None);
    }

    #[test]
    fn shl_signed() {
        check_instruction(ShiftKind::Left, LaneSign::Signed, ShiftInstr::Ishl);
    }

    #[test]
    fn shl_unsigned() {
        check_instruction(ShiftKind::Left, LaneSign::Unsigned, ShiftInstr::Ishl);
    }

    #[test]
    fn shr_signed() {
        check_instruction(ShiftKind::Right, LaneSign::Signed, ShiftInstr::Sshr);
    }

    #[test]
    fn shr_unsigned() {
        check_instruction(ShiftKind::Right, LaneSign::Unsigned, ShiftInstr::Ushr);
    }
}
