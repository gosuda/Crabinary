//! Operands, rvalues and scalar casts over SSA variables.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use cranelift_frontend::Variable;
use instance::layout::{LayoutId, Repr, Scalar};
use instance::mir::{BinaryOp, Operand, Place, ProjectionKind, Rvalue, UnaryOp};
use receipt::capability::capability_for_generate_construct;

use super::{Lowered, Lowerer, Var, scalar_type, unsupported};

/// How the integers of an operation are read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Signedness {
    Signed,
    Unsigned,
}

impl Signedness {
    fn pick<T>(self, signed: T, unsigned: T) -> T {
        match self {
            Signedness::Signed => signed,
            Signedness::Unsigned => unsigned,
        }
    }
}

impl Lowerer<'_> {
    /// The variable of a scalar local without projections.
    pub(super) fn scalar_var(&self, place: &Place) -> Lowered<Variable> {
        if !place.projection.is_empty() {
            return Err(unsupported());
        }
        match self.base_var(place)? {
            Var::Scalar(var) => Ok(var),
            _ => Err(unsupported()),
        }
    }

    /// The variables of a pair local without projections.
    pub(super) fn pair_var(&self, place: &Place) -> Lowered<(Variable, Variable)> {
        if !place.projection.is_empty() {
            return Err(unsupported());
        }
        match self.base_var(place)? {
            Var::Pair(first, second) => Ok((first, second)),
            _ => Err(unsupported()),
        }
    }

    fn base_var(&self, place: &Place) -> Lowered<Var> {
        let index = usize::try_from(place.local.0).map_err(|_| unsupported())?;
        self.vars.get(index).copied().ok_or_else(unsupported)
    }

    /// Reads a scalar operand.
    pub(super) fn operand(&mut self, operand: &Operand) -> Lowered<Value> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => self.place_value(place),
            Operand::Constant(id) => self.constant_value(*id),
        }
    }

    /// Reads the scalar value held by a place.
    pub(super) fn place_value(&mut self, place: &Place) -> Lowered<Value> {
        match place.projection.as_slice() {
            [] => self.read_scalar(place),
            [_] => self.read_pair_field(place),
            _ => Err(unsupported()),
        }
    }

    fn read_scalar(&mut self, place: &Place) -> Lowered<Value> {
        let Var::Scalar(var) = self.base_var(place)? else {
            return Err(unsupported());
        };
        self.builder.try_use_var(var).map_err(|_| unsupported())
    }

    fn read_pair_field(&mut self, place: &Place) -> Lowered<Value> {
        let [projection] = place.projection.as_slice() else {
            return Err(unsupported());
        };
        let Var::Pair(first, second) = self.base_var(place)? else {
            return Err(unsupported());
        };
        let index = match projection.kind {
            ProjectionKind::Field(0) => 0,
            ProjectionKind::Field(1) => 1,
            _ => return Err(unsupported()),
        };
        let var = if index == 0 { first } else { second };
        let value = self.builder.try_use_var(var).map_err(|_| unsupported())?;
        if self.type_of(value) != self.layout_type(projection.layout)? {
            return Err(unsupported());
        }
        Ok(value)
    }

    pub(super) fn type_of(&self, value: Value) -> Type {
        self.builder.func.dfg.value_type(value)
    }

    pub(super) fn layout_type(&self, id: LayoutId) -> Lowered<Type> {
        let layout = self.body.layouts.get(id).ok_or_else(unsupported)?;
        scalar_type(layout)?.ok_or_else(unsupported)
    }

    pub(super) fn signedness(&self, id: LayoutId) -> Signedness {
        match self.body.layouts.get(id).map(|layout| &layout.repr) {
            Some(Repr::Scalar(Scalar::Int { signed: true, .. })) => Signedness::Signed,
            _ => Signedness::Unsigned,
        }
    }

    pub(super) fn operand_signedness(&self, operand: &Operand) -> Lowered<Signedness> {
        let id = self
            .code
            .operand_layout(self.body, operand)
            .ok_or_else(unsupported)?;
        Ok(self.signedness(id))
    }

    pub(super) fn resize_int(
        &mut self,
        value: Value,
        to: Type,
        signedness: Signedness,
    ) -> Lowered<Value> {
        let from = self.type_of(value);
        if !from.is_int() || !to.is_int() {
            return Err(unsupported());
        }
        if from == to {
            return Ok(value);
        }
        if to.bytes() < from.bytes() {
            return Ok(self.builder.ins().ireduce(to, value));
        }
        Ok(match signedness {
            Signedness::Signed => self.builder.ins().sextend(to, value),
            Signedness::Unsigned => self.builder.ins().uextend(to, value),
        })
    }

    /// Evaluates an rvalue whose result is one scalar.
    pub(super) fn rvalue(&mut self, value: &Rvalue) -> Lowered<Value> {
        match value {
            Rvalue::Use(operand) => self.operand(operand),
            Rvalue::Cast {
                kind,
                operand,
                layout,
            } => self.cast(*kind, operand, *layout),
            Rvalue::Binary { op, left, right } => self.binary(*op, left, right),
            Rvalue::Unary { op, operand } => self.unary(*op, operand),
            Rvalue::AddressOf(place) => self.reborrow(place),
            Rvalue::ThreadLocalAddress(_) => Err(capability_for_generate_construct("thread-local")),
            Rvalue::Aggregate { .. } => Err(capability_for_generate_construct("aggregate")),
            Rvalue::Repeat { .. } | Rvalue::Discriminant(_) => Err(unsupported()),
        }
    }

    /// `&*pointer` is the pointer; no other address has a lowering.
    fn reborrow(&mut self, place: &Place) -> Lowered<Value> {
        let [projection] = place.projection.as_slice() else {
            return Err(unsupported());
        };
        if projection.kind != ProjectionKind::Deref {
            return Err(unsupported());
        }
        let Var::Scalar(var) = self.base_var(place)? else {
            return Err(unsupported());
        };
        self.builder.try_use_var(var).map_err(|_| unsupported())
    }

    /// `Not` of an unsigned byte has no lowering: its layout does not tell a
    /// `bool` from a `u8`.
    fn unary(&mut self, op: UnaryOp, operand: &Operand) -> Lowered<Value> {
        let value = self.operand(operand)?;
        let ty = self.type_of(value);
        let maybe_bool =
            ty == types::I8 && self.operand_signedness(operand)? == Signedness::Unsigned;
        match op {
            UnaryOp::Not if ty.is_int() && !maybe_bool => Ok(self.builder.ins().bnot(value)),
            UnaryOp::Neg if ty.is_int() => Ok(self.builder.ins().ineg(value)),
            UnaryOp::Neg if ty.is_float() => Ok(self.builder.ins().fneg(value)),
            UnaryOp::Not | UnaryOp::Neg | UnaryOp::PtrMetadata => Err(unsupported()),
        }
    }

    fn binary(&mut self, op: BinaryOp, left: &Operand, right: &Operand) -> Lowered<Value> {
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

    pub(super) fn overflow_binary(
        &mut self,
        op: BinaryOp,
        left: &Operand,
        right: &Operand,
    ) -> Lowered<(Value, Value)> {
        let signedness = self.operand_signedness(left)?;
        let lhs = self.operand(left)?;
        let rhs = self.operand(right)?;
        if self.type_of(lhs) != self.type_of(rhs) || !self.type_of(lhs).is_int() {
            return Err(unsupported());
        }
        self.overflow_instruction(op, lhs, rhs, signedness)
    }

    fn overflow_instruction(
        &mut self,
        op: BinaryOp,
        lhs: Value,
        rhs: Value,
        signedness: Signedness,
    ) -> Lowered<(Value, Value)> {
        Ok(match (op, signedness) {
            (BinaryOp::AddWithOverflow, Signedness::Signed) => {
                self.builder.ins().sadd_overflow(lhs, rhs)
            }
            (BinaryOp::AddWithOverflow, Signedness::Unsigned) => {
                self.builder.ins().uadd_overflow(lhs, rhs)
            }
            (BinaryOp::SubWithOverflow, Signedness::Signed) => {
                self.builder.ins().ssub_overflow(lhs, rhs)
            }
            (BinaryOp::SubWithOverflow, Signedness::Unsigned) => {
                self.builder.ins().usub_overflow(lhs, rhs)
            }
            (BinaryOp::MulWithOverflow, Signedness::Signed) => {
                self.builder.ins().smul_overflow(lhs, rhs)
            }
            (BinaryOp::MulWithOverflow, Signedness::Unsigned) => {
                self.builder.ins().umul_overflow(lhs, rhs)
            }
            _ => return Err(unsupported()),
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
        Ok(match op {
            BinaryOp::Add | BinaryOp::AddUnchecked => self.builder.ins().iadd(lhs, rhs),
            BinaryOp::Sub | BinaryOp::SubUnchecked => self.builder.ins().isub(lhs, rhs),
            BinaryOp::Mul | BinaryOp::MulUnchecked => self.builder.ins().imul(lhs, rhs),
            BinaryOp::Div | BinaryOp::Rem => self.divide(op, lhs, rhs, signedness),
            BinaryOp::BitXor => self.builder.ins().bxor(lhs, rhs),
            BinaryOp::BitAnd => self.builder.ins().band(lhs, rhs),
            BinaryOp::BitOr => self.builder.ins().bor(lhs, rhs),
            _ => return Err(unsupported()),
        })
    }

    fn divide(&mut self, op: BinaryOp, lhs: Value, rhs: Value, signedness: Signedness) -> Value {
        match (op == BinaryOp::Div, signedness) {
            (true, Signedness::Signed) => self.builder.ins().sdiv(lhs, rhs),
            (true, Signedness::Unsigned) => self.builder.ins().udiv(lhs, rhs),
            (false, Signedness::Signed) => self.builder.ins().srem(lhs, rhs),
            (false, Signedness::Unsigned) => self.builder.ins().urem(lhs, rhs),
        }
    }

    /// Cranelift has no float remainder, so `Rem` has no lowering.
    fn float_binary(&mut self, op: BinaryOp, lhs: Value, rhs: Value) -> Lowered<Value> {
        if let Some(condition) = float_condition(op) {
            return Ok(self.builder.ins().fcmp(condition, lhs, rhs));
        }
        Ok(match op {
            BinaryOp::Add => self.builder.ins().fadd(lhs, rhs),
            BinaryOp::Sub => self.builder.ins().fsub(lhs, rhs),
            BinaryOp::Mul => self.builder.ins().fmul(lhs, rhs),
            BinaryOp::Div => self.builder.ins().fdiv(lhs, rhs),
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

/// Masks raw bits to a byte width.
pub(crate) fn mask_bits(bits: u128, bytes: u32) -> u128 {
    match 1u128.checked_shl(bytes * 8) {
        Some(limit) => bits & (limit - 1),
        None => bits,
    }
}

/// The immediate whose two's complement bits are `bits`.
pub(crate) fn to_i64(bits: u128) -> Lowered<i64> {
    let raw = u64::try_from(bits).map_err(|_| unsupported())?;
    Ok(i64::from_ne_bytes(raw.to_ne_bytes()))
}
