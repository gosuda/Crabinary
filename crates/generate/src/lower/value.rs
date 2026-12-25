//! Operands, rvalues and scalar casts over SSA variables.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use cranelift_frontend::Variable;
use instance::constant::{ConstId, ConstScalar, ConstValue};
use instance::layout::{LayoutId, Repr, Scalar};
use instance::mir::{BinaryOp, CastKind, Operand, Place, ProjectionKind, Rvalue, UnaryOp};
use receipt::capability::capability_for_generate_construct;

use super::{Lowered, Lowerer, scalar_type, unsupported};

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
        self.base_var(place)
    }

    fn base_var(&self, place: &Place) -> Lowered<Variable> {
        let index = usize::try_from(place.local.0).map_err(|_| unsupported())?;
        self.vars
            .get(index)
            .copied()
            .flatten()
            .ok_or_else(unsupported)
    }

    /// Reads a scalar operand.
    pub(super) fn operand(&mut self, operand: &Operand) -> Lowered<Value> {
        match operand {
            Operand::Copy(place) | Operand::Move(place) => {
                let var = self.scalar_var(place)?;
                self.builder.try_use_var(var).map_err(|_| unsupported())
            }
            Operand::Constant(id) => self.constant_value(*id),
        }
    }

    pub(super) fn type_of(&self, value: Value) -> Type {
        self.builder.func.dfg.value_type(value)
    }

    fn layout_type(&self, id: LayoutId) -> Lowered<Type> {
        let layout = self.body.layouts.get(id).ok_or_else(unsupported)?;
        scalar_type(layout)?.ok_or_else(unsupported)
    }

    fn signedness(&self, id: LayoutId) -> Signedness {
        match self.body.layouts.get(id).map(|layout| &layout.repr) {
            Some(Repr::Scalar(Scalar::Int { signed: true, .. })) => Signedness::Signed,
            _ => Signedness::Unsigned,
        }
    }

    fn operand_signedness(&self, operand: &Operand) -> Lowered<Signedness> {
        let id = self
            .code
            .operand_layout(self.body, operand)
            .ok_or_else(unsupported)?;
        Ok(self.signedness(id))
    }

    fn resize_int(&mut self, value: Value, to: Type, signedness: Signedness) -> Lowered<Value> {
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

    fn constant_value(&mut self, id: ConstId) -> Lowered<Value> {
        let constant = self.body.constant(id).ok_or_else(unsupported)?;
        let ty = self.layout_type(constant.layout)?;
        let ConstValue::Scalar(ConstScalar::Int(bits)) = constant.value else {
            return Err(capability_for_generate_construct("scalar-constant"));
        };
        match ty {
            types::F32 => self.f32_constant(bits),
            types::F64 => self.f64_constant(bits),
            _ => self.int_constant(bits, ty),
        }
    }

    pub(super) fn f32_constant(&mut self, bits: u128) -> Lowered<Value> {
        let raw = u32::try_from(bits).map_err(|_| unsupported())?;
        Ok(self.builder.ins().f32const(Ieee32::with_bits(raw)))
    }

    pub(super) fn f64_constant(&mut self, bits: u128) -> Lowered<Value> {
        let raw = u64::try_from(bits).map_err(|_| unsupported())?;
        Ok(self.builder.ins().f64const(Ieee64::with_bits(raw)))
    }

    fn i128_constant(&mut self, bits: u128) -> Lowered<Value> {
        let low = u64::try_from(bits & u128::from(u64::MAX)).map_err(|_| unsupported())?;
        let high = u64::try_from(bits >> 64).map_err(|_| unsupported())?;
        let low = self
            .builder
            .ins()
            .iconst(types::I64, i64::from_ne_bytes(low.to_ne_bytes()));
        let high = self
            .builder
            .ins()
            .iconst(types::I64, i64::from_ne_bytes(high.to_ne_bytes()));
        Ok(self.builder.ins().iconcat(low, high))
    }

    pub(super) fn int_constant(&mut self, bits: u128, ty: Type) -> Lowered<Value> {
        if ty == types::I128 {
            return self.i128_constant(bits);
        }
        self.narrow_int_constant(bits, ty)
    }

    fn narrow_int_constant(&mut self, bits: u128, ty: Type) -> Lowered<Value> {
        let imm = to_i64(mask_bits(bits, ty.bytes()))?;
        Ok(self.builder.ins().iconst(ty, imm))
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
        let var = self.base_var(place)?;
        self.builder.try_use_var(var).map_err(|_| unsupported())
    }

    fn cast(&mut self, kind: CastKind, operand: &Operand, layout: LayoutId) -> Lowered<Value> {
        let to = self.layout_type(layout)?;
        let value = self.operand(operand)?;
        match kind {
            CastKind::IntToInt => {
                let signedness = self.operand_signedness(operand)?;
                self.resize_int(value, to, signedness)
            }
            CastKind::IntToFloat => {
                let signedness = self.operand_signedness(operand)?;
                self.int_to_float(value, to, signedness)
            }
            CastKind::FloatToInt => self.float_to_int(value, to, self.signedness(layout)),
            CastKind::FloatToFloat => self.resize_float(value, to),
            CastKind::PtrToPtr
            | CastKind::FnPtrToPtr
            | CastKind::PtrToAddress
            | CastKind::AddressToPtr
            | CastKind::Transmute => self.same_type(value, to),
        }
    }

    fn same_type(&self, value: Value, ty: Type) -> Lowered<Value> {
        if self.type_of(value) != ty {
            return Err(unsupported());
        }
        Ok(value)
    }

    fn int_to_float(&mut self, value: Value, to: Type, signedness: Signedness) -> Lowered<Value> {
        if !to.is_float() {
            return Err(unsupported());
        }
        if self.type_of(value) == types::I128 {
            return self.i128_to_float(value, to, signedness);
        }
        let wide = self.resize_int(value, types::I64, signedness)?;
        Ok(match signedness {
            Signedness::Signed => self.builder.ins().fcvt_from_sint(to, wide),
            Signedness::Unsigned => self.builder.ins().fcvt_from_uint(to, wide),
        })
    }

    /// Saturating conversion; unsupported widths have no lowering.
    fn float_to_int(&mut self, value: Value, to: Type, signedness: Signedness) -> Lowered<Value> {
        if !self.type_of(value).is_float() {
            return Err(unsupported());
        }
        if to == types::I128 {
            return self.float_to_i128(value, signedness);
        }
        if to != types::I32 && to != types::I64 {
            return Err(unsupported());
        }
        Ok(match signedness {
            Signedness::Signed => self.builder.ins().fcvt_to_sint_sat(to, value),
            Signedness::Unsigned => self.builder.ins().fcvt_to_uint_sat(to, value),
        })
    }

    fn resize_float(&mut self, value: Value, to: Type) -> Lowered<Value> {
        let from = self.type_of(value);
        if from == to {
            return Ok(value);
        }
        if !from.is_float() || !to.is_float() {
            return Err(unsupported());
        }
        Ok(if to.bytes() > from.bytes() {
            self.builder.ins().fpromote(to, value)
        } else {
            self.builder.ins().fdemote(to, value)
        })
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
pub(super) fn mask_bits(bits: u128, bytes: u32) -> u128 {
    match 1u128.checked_shl(bytes * 8) {
        Some(limit) => bits & (limit - 1),
        None => bits,
    }
}

/// The immediate whose two's complement bits are `bits`.
pub(super) fn to_i64(bits: u128) -> Lowered<i64> {
    let raw = u64::try_from(bits).map_err(|_| unsupported())?;
    Ok(i64::from_ne_bytes(raw.to_ne_bytes()))
}
