//! Checked arithmetic that reports an overflow witness.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::mir::BinaryOp;

use super::super::memory::Val;
use super::super::{Lowered, Lowerer};

impl Lowerer<'_> {
    /// The result and overflow flag of a checked operator, or `None` for
    /// another operator.
    pub(super) fn overflow(
        &mut self,
        op: BinaryOp,
        (lhs, rhs): (Value, Value),
        signed: bool,
    ) -> Lowered<Option<Val>> {
        let ty = self.type_of(lhs);
        let (result, flag) = match op {
            BinaryOp::AddWithOverflow if signed => self.builder.ins().sadd_overflow(lhs, rhs),
            BinaryOp::AddWithOverflow => self.builder.ins().uadd_overflow(lhs, rhs),
            BinaryOp::SubWithOverflow if signed => self.builder.ins().ssub_overflow(lhs, rhs),
            BinaryOp::SubWithOverflow => self.builder.ins().usub_overflow(lhs, rhs),
            BinaryOp::MulWithOverflow => self.wide_or_narrow_mul(lhs, rhs, signed, ty)?,
            _ => return Ok(None),
        };
        Ok(Some(Val::Pair(result, flag)))
    }

    fn wide_or_narrow_mul(
        &mut self,
        lhs: Value,
        rhs: Value,
        signed: bool,
        ty: Type,
    ) -> Lowered<(Value, Value)> {
        if ty == types::I128 {
            self.mul128_overflow(lhs, rhs, signed)
        } else {
            Ok(self.mul_overflow(lhs, rhs, signed))
        }
    }

    fn mul_overflow(&mut self, lhs: Value, rhs: Value, signed: bool) -> (Value, Value) {
        if signed {
            return self.builder.ins().smul_overflow(lhs, rhs);
        }
        self.builder.ins().umul_overflow(lhs, rhs)
    }

    /// The low and high `I64` words of an `I128` value.
    fn halves(&mut self, value: Value) -> Lowered<(Value, Value)> {
        let address = self.slot(16, 16)?;
        self.store_at(address, value);
        let low = self.load_as(types::I64, address);
        let high_address = self.add_offset(address, 8);
        let high = self.load_as(types::I64, high_address);
        Ok((low, high))
    }

    /// The low word and carry (0, 1 or 2) of `a + b + c` over `I64` words.
    fn mid_sum(&mut self, a: Value, b: Value, c: Value) -> (Value, Value) {
        let (sum, carry_b) = self.builder.ins().uadd_overflow(a, b);
        let (sum, carry_c) = self.builder.ins().uadd_overflow(sum, c);
        let carry_b = self.builder.ins().uextend(types::I64, carry_b);
        let carry_c = self.builder.ins().uextend(types::I64, carry_c);
        (sum, self.builder.ins().iadd(carry_b, carry_c))
    }

    /// The `I128` sign extension of the sign of its high word.
    fn sign_extended(&mut self, high: Value) -> Value {
        let shift = self.iconst(types::I64, 63);
        let mask = self.builder.ins().sshr(high, shift);
        self.builder.ins().iconcat(mask, mask)
    }

    fn mul128_overflow(&mut self, lhs: Value, rhs: Value, signed: bool) -> Lowered<(Value, Value)> {
        self.mul128_overflow_bits(lhs, rhs, signed)
    }

    /// 128-bit multiply-with-overflow from four 64-bit partial products.
    /// The wide high word is the overflow witness: nonzero for unsigned, and
    /// not the sign extension of the result for signed.
    fn mul128_overflow_bits(
        &mut self,
        lhs: Value,
        rhs: Value,
        signed: bool,
    ) -> Lowered<(Value, Value)> {
        let (a0, a1) = self.halves(lhs)?;
        let (b0, b1) = self.halves(rhs)?;
        let zero = self.iconst(types::I64, 0);
        let lo00 = self.builder.ins().imul(a0, b0);
        let hi00 = self.builder.ins().umulhi(a0, b0);
        let lo01 = self.builder.ins().imul(a0, b1);
        let hi01 = self.builder.ins().umulhi(a0, b1);
        let lo10 = self.builder.ins().imul(a1, b0);
        let hi10 = self.builder.ins().umulhi(a1, b0);
        let lo11 = self.builder.ins().imul(a1, b1);
        let hi11 = self.builder.ins().umulhi(a1, b1);
        let (mid, carry) = self.mid_sum(hi00, lo01, lo10);
        let result = self.builder.ins().iconcat(lo00, mid);
        let high = self.builder.ins().iconcat(lo11, zero);
        let high_term = self.builder.ins().iconcat(hi01, zero);
        let high = self.builder.ins().iadd(high, high_term);
        let high_term = self.builder.ins().iconcat(hi10, zero);
        let high = self.builder.ins().iadd(high, high_term);
        let high_term = self.builder.ins().iconcat(carry, zero);
        let high = self.builder.ins().iadd(high, high_term);
        let high_term = self.builder.ins().iconcat(zero, hi11);
        let high = self.builder.ins().iadd(high, high_term);
        let flag = if signed {
            let lhs_extension = self.sign_extended(a1);
            let term = self.builder.ins().band(rhs, lhs_extension);
            let adjusted = self.builder.ins().isub(high, term);
            let rhs_extension = self.sign_extended(b1);
            let term = self.builder.ins().band(lhs, rhs_extension);
            let adjusted = self.builder.ins().isub(adjusted, term);
            let sign_mid = self.sign_extended(mid);
            self.builder.ins().icmp(IntCC::NotEqual, adjusted, sign_mid)
        } else {
            let zero128 = self.builder.ins().iconcat(zero, zero);
            self.builder.ins().icmp(IntCC::NotEqual, high, zero128)
        };
        Ok((result, flag))
    }
}
