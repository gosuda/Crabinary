//! Integer bit intrinsics.

use cranelift_codegen::ir::{InstBuilder, Value, types};

use super::intrinsic::{Handler, Intrinsic};
use super::memory::Val;
use super::{Lowered, Lowerer, construct, ensure, register_type};

#[derive(Clone, Copy)]
enum Count {
    Population,
    Leading,
    Trailing,
}

pub(super) const HANDLERS: &[(&str, Handler)] = &[
    ("rotate_left", |lowerer, call| lowerer.rotate_left(call)),
    ("rotate_right", |lowerer, call| lowerer.rotate_right(call)),
    ("unchecked_funnel_shl", |lowerer, call| {
        lowerer.funnel_shift_left(call)
    }),
    ("unchecked_funnel_shr", |lowerer, call| {
        lowerer.funnel_shift_right(call)
    }),
    ("ctpop", |lowerer, call| {
        lowerer.count(call, Count::Population)
    }),
    ("ctlz", |lowerer, call| lowerer.count(call, Count::Leading)),
    ("ctlz_nonzero", |lowerer, call| {
        lowerer.count(call, Count::Leading)
    }),
    ("cttz", |lowerer, call| lowerer.count(call, Count::Trailing)),
    ("cttz_nonzero", |lowerer, call| {
        lowerer.count(call, Count::Trailing)
    }),
    ("bswap", |lowerer, call| lowerer.byte_swap(call)),
    ("bitreverse", |lowerer, call| {
        let value = lowerer.scalar_argument(call, 0)?;
        Ok(Val::Scalar(lowerer.builder.ins().bitrev(value)))
    }),
    ("saturating_add", |lowerer, call| {
        lowerer.saturating_add(call)
    }),
    ("saturating_sub", |lowerer, call| {
        lowerer.saturating_sub(call)
    }),
];

impl Lowerer<'_> {
    fn rotate_operands(&mut self, call: &Intrinsic<'_>) -> Lowered<(Value, Value)> {
        let value = self.scalar_argument(call, 0)?;
        let amount = self.scalar_argument(call, 1)?;
        ensure(self.type_of(value).is_int() && self.type_of(amount).is_int())?;
        Ok((value, amount))
    }

    fn rotate_left(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let (value, amount) = self.rotate_operands(call)?;
        Ok(Val::Scalar(self.builder.ins().rotl(value, amount)))
    }

    fn rotate_right(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let (value, amount) = self.rotate_operands(call)?;
        Ok(Val::Scalar(self.builder.ins().rotr(value, amount)))
    }

    /// The operands `(high, low, shift, width - 1 - shift)` of a funnel shift, `shift < width`.
    fn funnel_operands(&mut self, call: &Intrinsic<'_>) -> Lowered<[Value; 4]> {
        let high = self.scalar_argument(call, 0)?;
        let low = self.scalar_argument(call, 1)?;
        let shift = self.scalar_argument(call, 2)?;
        let ty = self.type_of(high);
        ensure(ty == self.type_of(low))?;
        let amount = self.type_of(shift);
        let width = self.int_const(amount, u128::from(ty.bits() - 1))?;
        let rest = self.builder.ins().isub(width, shift);
        Ok([high, low, shift, rest])
    }

    /// The high half of `high:low` shifted left.
    fn funnel_shift_left(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let [high, low, shift, rest] = self.funnel_operands(call)?;
        let upper = self.builder.ins().ishl(high, shift);
        let carried = self.builder.ins().ushr_imm_u(low, 1);
        let carried = self.builder.ins().ushr(carried, rest);
        Ok(Val::Scalar(self.builder.ins().bor(upper, carried)))
    }

    /// The low half of `high:low` shifted right.
    fn funnel_shift_right(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let [high, low, shift, rest] = self.funnel_operands(call)?;
        let lower = self.builder.ins().ushr(low, shift);
        let carried = self.builder.ins().ishl_imm_u(high, 1);
        let carried = self.builder.ins().ishl(carried, rest);
        Ok(Val::Scalar(self.builder.ins().bor(lower, carried)))
    }

    /// A bit count, resized to the `u32` result.
    fn count(&mut self, call: &Intrinsic<'_>, kind: Count) -> Lowered<Val> {
        let value = self.scalar_argument(call, 0)?;
        ensure(self.type_of(value).bits() <= 64)?;
        let result = match kind {
            Count::Population => self.builder.ins().popcnt(value),
            Count::Leading => self.builder.ins().clz(value),
            Count::Trailing => self.builder.ins().ctz(value),
        };
        let ty = register_type(self.layout(call.dest)?)?;
        self.resize_int(result, ty, false).map(Val::Scalar)
    }

    fn byte_swap(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let value = self.scalar_argument(call, 0)?;
        if self.type_of(value) == types::I8 {
            return Ok(Val::Scalar(value));
        }
        Ok(Val::Scalar(self.builder.ins().bswap(value)))
    }

    fn saturating_operands(&mut self, call: &Intrinsic<'_>) -> Lowered<(bool, Value, Value)> {
        let [left, right] = call.args else {
            return Err(construct("arithmetic"));
        };
        let signed = self.is_signed(left)?;
        let lhs = self.value(left)?;
        let rhs = self.value(right)?;
        let ty = self.type_of(lhs);
        ensure(ty.is_int() && ty == self.type_of(rhs))?;
        Ok((signed, lhs, rhs))
    }

    /// Unsigned results clamp to 0 or all ones; signed ones clamp toward the
    /// sign of the left operand.
    fn saturating_add(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let (signed, lhs, rhs) = self.saturating_operands(call)?;
        let (result, flag) = if signed {
            self.builder.ins().sadd_overflow(lhs, rhs)
        } else {
            self.builder.ins().uadd_overflow(lhs, rhs)
        };
        let limit = if signed {
            self.signed_limit(lhs)?
        } else {
            let ty = self.type_of(lhs);
            self.int_const(ty, u128::MAX >> (128 - ty.bits()))?
        };
        Ok(self.clamp(flag, limit, result))
    }

    fn saturating_sub(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let (signed, lhs, rhs) = self.saturating_operands(call)?;
        let (result, flag) = if signed {
            self.builder.ins().ssub_overflow(lhs, rhs)
        } else {
            self.builder.ins().usub_overflow(lhs, rhs)
        };
        let limit = if signed {
            self.signed_limit(lhs)?
        } else {
            let ty = self.type_of(lhs);
            self.int_const(ty, 0)?
        };
        Ok(self.clamp(flag, limit, result))
    }

    fn clamp(&mut self, flag: Value, limit: Value, result: Value) -> Val {
        Val::Scalar(self.builder.ins().select(flag, limit, result))
    }

    fn signed_limit(&mut self, lhs: Value) -> Lowered<Value> {
        let ty = self.type_of(lhs);
        let ones = u128::MAX >> (128 - ty.bits());
        let minimum = self.int_const(ty, 1 << (ty.bits() - 1))?;
        let maximum = self.int_const(ty, ones >> 1)?;
        let sign = u64::from(ty.bits() - 1);
        let sign = self.iconst(types::I32, sign);
        let shifted = self.builder.ins().ushr(lhs, sign);
        let shifted = self.resize_int(shifted, types::I8, false)?;
        Ok(self.builder.ins().select(shifted, minimum, maximum))
    }
}
