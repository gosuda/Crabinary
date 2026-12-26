//! Binary and unary operators.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{AbiParam, InstBuilder, Type, Value, types};
use instance::layout::{LayoutId, Repr, Scalar};
use instance::mir::{BinaryOp, Operand, UnaryOp};

use super::memory::Val;
use super::{Lowered, Lowerer, construct, ensure, unsupported};

mod mul;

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
        if let (Ok(pair), Ok(other)) = (
            lhs.pair(construct("arithmetic")),
            rhs.pair(construct("arithmetic")),
        ) {
            return self.pair_compare(op, pair, other).map(Val::Scalar);
        }
        let lhs = lhs.scalar(construct("arithmetic"))?;
        let rhs = rhs.scalar(construct("arithmetic"))?;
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
            _ => return Err(construct("arithmetic")),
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
            _ => return Err(construct("arithmetic")),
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
            UnaryOp::Not | UnaryOp::Neg | UnaryOp::PtrMetadata => Err(construct("arithmetic")),
        }
    }

    fn metadata(&mut self, operand: &Operand) -> Lowered<Val> {
        match self.operand(operand)?.0 {
            Val::Pair(_, meta) => Ok(Val::Scalar(meta)),
            Val::Scalar(_) | Val::None => Ok(Val::None),
            Val::Wide(_) | Val::Memory(_) => Err(construct("memory-access")),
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
