//! Binary and unary operators.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{AbiParam, InstBuilder, Type, Value, types};
use instance::layout::{LayoutId, Repr, Scalar};
use instance::mir::{BinaryOp, Operand, UnaryOp};

use super::memory::Val;
use super::{Lowered, Lowerer, ensure, unsupported};

impl Lowerer<'_> {
    pub(super) fn is_signed(&self, operand: &Operand) -> Lowered<bool> {
        self.is_signed_layout(self.operand_layout(operand)?)
    }

    pub(super) fn is_signed_layout(&self, id: LayoutId) -> Lowered<bool> {
        let layout = self.layout(id)?;
        Ok(matches!(
            layout.repr,
            Repr::Scalar(Scalar::Int { signed: true, .. })
        ))
    }

    pub(super) fn type_of(&self, value: Value) -> Type {
        self.builder.func.dfg.value_type(value)
    }

    pub(super) fn resize_int(&mut self, value: Value, to: Type, signed: bool) -> Lowered<Value> {
        let from = self.type_of(value);
        ensure(from.is_int() && to.is_int())?;
        if from == to {
            return Ok(value);
        }
        if to.bits() < from.bits() {
            return Ok(self.builder.ins().ireduce(to, value));
        }
        if signed {
            return Ok(self.builder.ins().sextend(to, value));
        }
        Ok(self.builder.ins().uextend(to, value))
    }

    pub(super) fn binary(&mut self, op: BinaryOp, left: &Operand, right: &Operand) -> Lowered<Val> {
        let signed = self.is_signed(left)?;
        let lhs = self.operand(left)?.0;
        let rhs = self.operand(right)?.0;
        if let (Ok(pair), Ok(other)) = (lhs.pair(), rhs.pair()) {
            return self.pair_compare(op, pair, other).map(Val::Scalar);
        }
        let lhs = lhs.scalar()?;
        let rhs = rhs.scalar()?;
        if op == BinaryOp::Offset {
            return self.pointer_offset(left, lhs, rhs).map(Val::Scalar);
        }
        if is_shift(op) {
            return self.shift(op, lhs, rhs, signed).map(Val::Scalar);
        }
        self.matched_binary(op, (lhs, rhs), signed)
    }

    fn matched_binary(
        &mut self,
        op: BinaryOp,
        (lhs, rhs): (Value, Value),
        signed: bool,
    ) -> Lowered<Val> {
        ensure(self.type_of(lhs) == self.type_of(rhs))?;
        if self.type_of(lhs).is_float() {
            return self.float_binary(op, lhs, rhs).map(Val::Scalar);
        }
        ensure(self.type_of(lhs).is_int())?;
        if let Some(pair) = self.overflow(op, (lhs, rhs), signed)? {
            return Ok(pair);
        }
        if op == BinaryOp::Cmp {
            return Ok(Val::Scalar(self.compare(lhs, rhs, signed)));
        }
        self.int_binary(op, lhs, rhs, signed).map(Val::Scalar)
    }

    /// `Ordering` is -1, 0 or 1 in one byte.
    fn compare(&mut self, lhs: Value, rhs: Value, signed: bool) -> Value {
        let (greater, less) = if signed {
            (IntCC::SignedGreaterThan, IntCC::SignedLessThan)
        } else {
            (IntCC::UnsignedGreaterThan, IntCC::UnsignedLessThan)
        };
        let greater = self.builder.ins().icmp(greater, lhs, rhs);
        let less = self.builder.ins().icmp(less, lhs, rhs);
        self.builder.ins().isub(greater, less)
    }

    /// Equality or inequality of a pair of words.
    fn pair_compare(
        &mut self,
        op: BinaryOp,
        a: (Value, Value),
        b: (Value, Value),
    ) -> Lowered<Value> {
        ensure(matches!(op, BinaryOp::Eq | BinaryOp::Ne))?;
        ensure(self.type_of(a.0) == self.type_of(b.0) && self.type_of(a.0).is_int())?;
        ensure(self.type_of(a.1) == self.type_of(b.1) && self.type_of(a.1).is_int())?;
        let cc = if op == BinaryOp::Eq {
            IntCC::Equal
        } else {
            IntCC::NotEqual
        };
        let first = self.builder.ins().icmp(cc, a.0, b.0);
        let second = self.builder.ins().icmp(cc, a.1, b.1);
        Ok(match op {
            BinaryOp::Eq => self.builder.ins().band(first, second),
            _ => self.builder.ins().bor(first, second),
        })
    }

    /// Cranelift masks the shift amount by the width of the shifted value.
    fn shift(&mut self, op: BinaryOp, lhs: Value, rhs: Value, signed: bool) -> Lowered<Value> {
        ensure(self.type_of(lhs).is_int() && self.type_of(rhs).is_int())?;
        if matches!(op, BinaryOp::Shl | BinaryOp::ShlUnchecked) {
            return Ok(self.builder.ins().ishl(lhs, rhs));
        }
        if signed {
            return Ok(self.builder.ins().sshr(lhs, rhs));
        }
        Ok(self.builder.ins().ushr(lhs, rhs))
    }

    fn pointer_offset(&mut self, left: &Operand, pointer: Value, count: Value) -> Lowered<Value> {
        let size = self.pointee_size(left)?;
        let count = self.resize_int(count, types::I64, false)?;
        let element = self.iconst(types::I64, size);
        let bytes = self.builder.ins().imul(count, element);
        Ok(self.builder.ins().iadd(pointer, bytes))
    }

    /// The size of the sized pointee of a pointer operand.
    pub(super) fn pointee_size(&self, operand: &Operand) -> Lowered<u64> {
        let layout = self.layout(self.operand_layout(operand)?)?;
        let pointee = layout.pointee.ok_or_else(unsupported)?;
        Ok(self.layout(pointee)?.size)
    }

    /// The result and overflow flag of a checked operator, or `None` for
    /// another operator.
    fn overflow(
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
        ty: cranelift_codegen::ir::Type,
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

    fn int_binary(&mut self, op: BinaryOp, lhs: Value, rhs: Value, signed: bool) -> Lowered<Value> {
        if let Some(condition) = int_condition(op, signed) {
            return Ok(self.builder.ins().icmp(condition, lhs, rhs));
        }
        if let Some(value) = self.bit_binary(op, lhs, rhs) {
            return Ok(value);
        }
        Ok(match op {
            BinaryOp::Add | BinaryOp::AddUnchecked => self.builder.ins().iadd(lhs, rhs),
            BinaryOp::Sub | BinaryOp::SubUnchecked => self.builder.ins().isub(lhs, rhs),
            BinaryOp::Mul | BinaryOp::MulUnchecked => self.builder.ins().imul(lhs, rhs),
            BinaryOp::Div => return self.quotient((lhs, rhs), signed),
            BinaryOp::Rem => return self.remainder((lhs, rhs), signed),
            _ => return Err(unsupported()),
        })
    }

    fn bit_binary(&mut self, op: BinaryOp, lhs: Value, rhs: Value) -> Option<Value> {
        match op {
            BinaryOp::BitXor => Some(self.builder.ins().bxor(lhs, rhs)),
            BinaryOp::BitAnd => Some(self.builder.ins().band(lhs, rhs)),
            BinaryOp::BitOr => Some(self.builder.ins().bor(lhs, rhs)),
            _ => None,
        }
    }

    /// x64 has no 128-bit divide; the compiler builtins supply it.
    fn wide_divide(&mut self, name: &'static str, lhs: Value, rhs: Value) -> Lowered<Value> {
        let param = AbiParam::new(types::I128);
        let results = self.call_runtime(name, &[param, param], &[param], &[lhs, rhs])?;
        results.first().copied().ok_or_else(unsupported)
    }

    fn quotient(&mut self, (lhs, rhs): (Value, Value), signed: bool) -> Lowered<Value> {
        if self.type_of(lhs) == types::I128 {
            let name = ["__udivti3", "__divti3"][usize::from(signed)];
            return self.wide_divide(name, lhs, rhs);
        }
        if signed {
            return Ok(self.builder.ins().sdiv(lhs, rhs));
        }
        Ok(self.builder.ins().udiv(lhs, rhs))
    }

    fn remainder(&mut self, (lhs, rhs): (Value, Value), signed: bool) -> Lowered<Value> {
        if self.type_of(lhs) == types::I128 {
            let name = ["__umodti3", "__modti3"][usize::from(signed)];
            return self.wide_divide(name, lhs, rhs);
        }
        if signed {
            return Ok(self.builder.ins().srem(lhs, rhs));
        }
        Ok(self.builder.ins().urem(lhs, rhs))
    }

    fn float_binary(&mut self, op: BinaryOp, lhs: Value, rhs: Value) -> Lowered<Value> {
        if let Some(condition) = float_condition(op) {
            return Ok(self.builder.ins().fcmp(condition, lhs, rhs));
        }
        Ok(match op {
            BinaryOp::Add => self.builder.ins().fadd(lhs, rhs),
            BinaryOp::Sub => self.builder.ins().fsub(lhs, rhs),
            BinaryOp::Mul => self.builder.ins().fmul(lhs, rhs),
            BinaryOp::Div => self.builder.ins().fdiv(lhs, rhs),
            BinaryOp::Rem => return self.float_remainder(lhs, rhs),
            _ => return Err(unsupported()),
        })
    }

    fn float_remainder(&mut self, lhs: Value, rhs: Value) -> Lowered<Value> {
        let ty = self.type_of(lhs);
        let name = if ty == types::F32 { "fmodf" } else { "fmod" };
        let param = AbiParam::new(ty);
        let results = self.call_runtime(name, &[param, param], &[param], &[lhs, rhs])?;
        results.first().copied().ok_or_else(unsupported)
    }

    /// `Not` of a `bool` flips the low bit; `Not` of an integer flips every bit.
    pub(super) fn unary(&mut self, op: UnaryOp, operand: &Operand) -> Lowered<Val> {
        if op == UnaryOp::PtrMetadata {
            return self.metadata(operand);
        }
        let layout = self.layout(self.operand_layout(operand)?)?.repr.clone();
        let value = self.value(operand)?;
        let ty = self.type_of(value);
        match op {
            UnaryOp::Not if layout == Repr::Scalar(Scalar::Bool) => {
                Ok(Val::Scalar(self.builder.ins().bxor_imm_u(value, 1)))
            }
            UnaryOp::Not if ty.is_int() => Ok(Val::Scalar(self.builder.ins().bnot(value))),
            UnaryOp::Neg if ty.is_int() => Ok(Val::Scalar(self.builder.ins().ineg(value))),
            UnaryOp::Neg if ty.is_float() => Ok(Val::Scalar(self.builder.ins().fneg(value))),
            UnaryOp::Not | UnaryOp::Neg | UnaryOp::PtrMetadata => Err(unsupported()),
        }
    }

    fn metadata(&mut self, operand: &Operand) -> Lowered<Val> {
        match self.operand(operand)?.0 {
            Val::Pair(_, meta) => Ok(Val::Scalar(meta)),
            Val::Scalar(_) | Val::None => Ok(Val::None),
            Val::Wide(_) | Val::Memory(_) => Err(unsupported()),
        }
    }
}

fn is_shift(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Shl | BinaryOp::ShlUnchecked | BinaryOp::Shr | BinaryOp::ShrUnchecked
    )
}

fn int_condition(op: BinaryOp, signed: bool) -> Option<IntCC> {
    let pick = |s, u| if signed { s } else { u };
    Some(match op {
        BinaryOp::Eq => IntCC::Equal,
        BinaryOp::Ne => IntCC::NotEqual,
        BinaryOp::Lt => pick(IntCC::SignedLessThan, IntCC::UnsignedLessThan),
        BinaryOp::Le => pick(IntCC::SignedLessThanOrEqual, IntCC::UnsignedLessThanOrEqual),
        BinaryOp::Gt => pick(IntCC::SignedGreaterThan, IntCC::UnsignedGreaterThan),
        BinaryOp::Ge => pick(
            IntCC::SignedGreaterThanOrEqual,
            IntCC::UnsignedGreaterThanOrEqual,
        ),
        _ => return None,
    })
}

/// Rust float comparisons are false on NaN, except `!=`.
fn float_condition(op: BinaryOp) -> Option<FloatCC> {
    Some(match op {
        BinaryOp::Eq => FloatCC::Equal,
        BinaryOp::Ne => FloatCC::NotEqual,
        BinaryOp::Lt => FloatCC::LessThan,
        BinaryOp::Le => FloatCC::LessThanOrEqual,
        BinaryOp::Gt => FloatCC::GreaterThan,
        BinaryOp::Ge => FloatCC::GreaterThanOrEqual,
        _ => return None,
    })
}
