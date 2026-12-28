//! Binary scalar arithmetic, pointer offsets and comparisons.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{InstBuilder, TrapCode, Type, Value, types};
use instance::layout::{Repr, Tail};
use instance::mir::{BinaryOp, Operand};

use super::value::Signedness;
use super::{Lowered, Lowerer, memory, place, scalar_value_type, unsupported};

impl Lowerer<'_> {
    pub(super) fn binary(
        &mut self,
        op: BinaryOp,
        left: &Operand,
        right: &Operand,
    ) -> Lowered<Value> {
        if matches!(op, BinaryOp::Eq | BinaryOp::Ne)
            && let Repr::ScalarPair(a, b) = self.layout_of(self.operand_layout(left)?)?.repr
        {
            let types = (scalar_value_type(a)?, scalar_value_type(b)?);
            return self.pair_compare(op, [left, right], types);
        }
        self.scalar_binary(op, left, right)
    }

    fn scalar_binary(&mut self, op: BinaryOp, left: &Operand, right: &Operand) -> Lowered<Value> {
        if op == BinaryOp::Offset {
            return self.pointer_offset(left, right);
        }
        let signedness = self.operand_signedness(left)?;
        let lhs = self.operand(left)?;
        let rhs = self.operand(right)?;
        if is_shift(op) {
            return self.shift(op, lhs, rhs, signedness);
        }
        if self.type_of(lhs) != self.type_of(rhs) {
            return Err(unsupported());
        }
        if self.type_of(lhs).is_float() {
            return self.float_binary(op, lhs, rhs);
        }
        self.int_binary(op, lhs, rhs, signedness)
    }

    fn pair_types(&self, operand: &Operand) -> Lowered<(Type, Type)> {
        let Repr::ScalarPair(a, b) = self.layout_of(self.operand_layout(operand)?)?.repr else {
            return Err(unsupported());
        };
        Ok((scalar_value_type(a)?, scalar_value_type(b)?))
    }

    fn pair_compare(
        &mut self,
        op: BinaryOp,
        [left, right]: [&Operand; 2],
        types: (Type, Type),
    ) -> Lowered<Value> {
        if !types.0.is_int() || !types.1.is_int() {
            return Err(unsupported());
        }
        if types != self.pair_types(right)? {
            return Err(unsupported());
        }
        let left_pair = memory::read_pair_operand(self, left, types)?;
        let right_pair = memory::read_pair_operand(self, right, types)?;
        let first = self
            .builder
            .ins()
            .icmp(IntCC::Equal, left_pair.0, right_pair.0);
        let second = self
            .builder
            .ins()
            .icmp(IntCC::Equal, left_pair.1, right_pair.1);
        let equal = self.builder.ins().band(first, second);
        if op == BinaryOp::Ne {
            return Ok(self.builder.ins().bxor_imm_u(equal, 1));
        }
        Ok(equal)
    }

    pub(super) fn pointee_stride(&self, ptr_operand: &Operand) -> Lowered<u64> {
        let left_id = self.operand_layout(ptr_operand)?;
        let pointee_id = self.layout_of(left_id)?.pointee.ok_or_else(unsupported)?;
        let pointee = self.layout_of(pointee_id)?;
        match pointee.repr {
            Repr::Memory(Tail::Slice | Tail::TraitObject) => Err(unsupported()),
            Repr::Scalar(_)
            | Repr::ScalarPair(_, _)
            | Repr::Memory(Tail::Sized)
            | Repr::Vector { .. } => Ok(pointee.size),
        }
    }

    fn pointer_offset(&mut self, left: &Operand, right: &Operand) -> Lowered<Value> {
        let stride = self.pointee_stride(left)?;
        let base = self.typed_operand(left, types::I64)?;
        let right_sign = self.operand_signedness(right)?;
        let raw_count = self.operand(right)?;
        let count = self.resize_int(raw_count, types::I64, right_sign)?;
        place::add_scaled_offset(self, base, count, stride)
    }

    /// Cranelift masks the shift amount by the width of the shifted value.
    fn shift(
        &mut self,
        op: BinaryOp,
        lhs: Value,
        rhs: Value,
        signedness: Signedness,
    ) -> Lowered<Value> {
        if !self.type_of(lhs).is_int() || !self.type_of(rhs).is_int() {
            return Err(unsupported());
        }
        Ok(match (op, signedness) {
            (BinaryOp::Shl | BinaryOp::ShlUnchecked, _) => self.builder.ins().ishl(lhs, rhs),
            (_, Signedness::Signed) => self.builder.ins().sshr(lhs, rhs),
            (_, Signedness::Unsigned) => self.builder.ins().ushr(lhs, rhs),
        })
    }

    fn int_binary(
        &mut self,
        op: BinaryOp,
        lhs: Value,
        rhs: Value,
        signedness: Signedness,
    ) -> Lowered<Value> {
        if let Some(condition) = int_condition(op, signedness) {
            return Ok(self.builder.ins().icmp(condition, lhs, rhs));
        }
        if self.is_i128_division(op, lhs) {
            return self.i128_divide(op, lhs, rhs, signedness);
        }
        self.int_arithmetic(op, lhs, rhs, signedness)
    }

    fn is_i128_division(&self, op: BinaryOp, lhs: Value) -> bool {
        matches!(op, BinaryOp::Div | BinaryOp::Rem) && self.type_of(lhs) == types::I128
    }

    fn int_arithmetic(
        &mut self,
        op: BinaryOp,
        lhs: Value,
        rhs: Value,
        signedness: Signedness,
    ) -> Lowered<Value> {
        Ok(match op {
            BinaryOp::Add | BinaryOp::AddUnchecked => self.builder.ins().iadd(lhs, rhs),
            BinaryOp::Sub | BinaryOp::SubUnchecked => self.builder.ins().isub(lhs, rhs),
            BinaryOp::Mul | BinaryOp::MulUnchecked => self.builder.ins().imul(lhs, rhs),
            BinaryOp::Div | BinaryOp::Rem => return self.divide(op, lhs, rhs, signedness),
            BinaryOp::BitXor | BinaryOp::BitAnd | BinaryOp::BitOr => self.bitwise(op, lhs, rhs),
            BinaryOp::Cmp => self.three_way_cmp(lhs, rhs, signedness),
            _ => return Err(unsupported()),
        })
    }

    fn bitwise(&mut self, op: BinaryOp, lhs: Value, rhs: Value) -> Value {
        match op {
            BinaryOp::BitXor => self.builder.ins().bxor(lhs, rhs),
            BinaryOp::BitAnd => self.builder.ins().band(lhs, rhs),
            _ => self.builder.ins().bor(lhs, rhs),
        }
    }

    fn three_way_cmp(&mut self, lhs: Value, rhs: Value, signedness: Signedness) -> Value {
        let gt_cc = signedness.pick(IntCC::SignedGreaterThan, IntCC::UnsignedGreaterThan);
        let lt_cc = signedness.pick(IntCC::SignedLessThan, IntCC::UnsignedLessThan);
        let gt = self.builder.ins().icmp(gt_cc, lhs, rhs);
        let lt = self.builder.ins().icmp(lt_cc, lhs, rhs);
        self.builder.ins().isub(gt, lt)
    }

    fn divide(
        &mut self,
        op: BinaryOp,
        lhs: Value,
        rhs: Value,
        signedness: Signedness,
    ) -> Lowered<Value> {
        if op == BinaryOp::Rem && signedness == Signedness::Signed {
            self.guard_signed_int_overflow(lhs, rhs)?;
        }
        Ok(match (op == BinaryOp::Div, signedness) {
            (true, Signedness::Signed) => self.builder.ins().sdiv(lhs, rhs),
            (true, Signedness::Unsigned) => self.builder.ins().udiv(lhs, rhs),
            (false, Signedness::Signed) => self.builder.ins().srem(lhs, rhs),
            (false, Signedness::Unsigned) => self.builder.ins().urem(lhs, rhs),
        })
    }

    pub(super) fn guard_signed_int_overflow(&mut self, lhs: Value, rhs: Value) -> Lowered<()> {
        let ty = self.type_of(lhs);
        if !ty.is_int() {
            return Err(unsupported());
        }
        let bits = ty.bytes() * 8;
        let minimum = self.int_constant(1_u128 << (bits - 1), ty)?;
        let negative_one = self.int_constant(u128::MAX, ty)?;
        let dividend_minimum = self.builder.ins().icmp(IntCC::Equal, lhs, minimum);
        let divisor_negative_one = self.builder.ins().icmp(IntCC::Equal, rhs, negative_one);
        let overflow = self
            .builder
            .ins()
            .band(dividend_minimum, divisor_negative_one);
        self.builder
            .ins()
            .trapnz(overflow, TrapCode::INTEGER_OVERFLOW);
        Ok(())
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
}

fn is_shift(op: BinaryOp) -> bool {
    matches!(
        op,
        BinaryOp::Shl | BinaryOp::ShlUnchecked | BinaryOp::Shr | BinaryOp::ShrUnchecked
    )
}

fn int_condition(op: BinaryOp, signedness: Signedness) -> Option<IntCC> {
    Some(match op {
        BinaryOp::Eq => IntCC::Equal,
        BinaryOp::Ne => IntCC::NotEqual,
        BinaryOp::Lt => signedness.pick(IntCC::SignedLessThan, IntCC::UnsignedLessThan),
        BinaryOp::Le => {
            signedness.pick(IntCC::SignedLessThanOrEqual, IntCC::UnsignedLessThanOrEqual)
        }
        BinaryOp::Gt => signedness.pick(IntCC::SignedGreaterThan, IntCC::UnsignedGreaterThan),
        BinaryOp::Ge => signedness.pick(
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
