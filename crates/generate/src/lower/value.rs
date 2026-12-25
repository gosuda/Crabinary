//! Scalar operands, unary operations, arithmetic binary operations and pointer offsets.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::constant::{ConstId, ConstScalar, ConstValue};
use instance::layout::{Layout, LayoutId, Repr, Scalar, Tail};
use instance::mir::{BinaryOp, Operand, Rvalue, UnaryOp};
use receipt::capability::capability_for_generate_construct;

use super::locals::is_wide_pointer;
use super::{Lowered, Lowerer, place, scalar_type, unsupported};

/// How the integers of an operation are read.
#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum Signedness {
    Signed,
    Unsigned,
}

impl Signedness {
    pub(super) fn pick<T>(self, signed: T, unsigned: T) -> T {
        match self {
            Signedness::Signed => signed,
            Signedness::Unsigned => unsigned,
        }
    }
}

impl Lowerer<'_> {
    pub(super) fn layout_of(&self, id: LayoutId) -> Lowered<&Layout> {
        self.body.layouts.get(id).ok_or_else(unsupported)
    }

    pub(super) fn type_of(&self, value: Value) -> Type {
        self.builder.func.dfg.value_type(value)
    }

    pub(super) fn layout_type(&self, id: LayoutId) -> Lowered<Type> {
        let layout = self.layout_of(id)?;
        scalar_type(layout)?.ok_or_else(unsupported)
    }

    /// Reads a scalar operand from a place or constant.
    pub(super) fn operand(&mut self, operand: &Operand) -> Lowered<Value> {
        match operand {
            Operand::Copy(target) | Operand::Move(target) => place::read_scalar_place(self, target),
            Operand::Constant(id) => self.constant_value(*id),
        }
    }

    pub(super) fn typed_operand(&mut self, operand: &Operand, ty: Type) -> Lowered<Value> {
        let value = self.operand(operand)?;
        if self.type_of(value) != ty {
            return Err(unsupported());
        }
        Ok(value)
    }

    pub(super) fn signedness(&self, id: LayoutId) -> Signedness {
        match self.body.layouts.get(id).map(|layout| &layout.repr) {
            Some(Repr::Scalar(Scalar::Int { signed: true, .. })) => Signedness::Signed,
            _ => Signedness::Unsigned,
        }
    }

    pub(super) fn operand_signedness(&self, operand: &Operand) -> Lowered<Signedness> {
        let id = self.operand_layout(operand)?;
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

    pub(super) fn const_scalar_value(&mut self, scalar: &ConstScalar, ty: Type) -> Lowered<Value> {
        let ConstScalar::Int(bits) = *scalar else {
            return Err(capability_for_generate_construct("scalar-constant"));
        };
        if ty == types::F32 {
            let raw = u32::try_from(bits).map_err(|_| unsupported())?;
            return Ok(self.builder.ins().f32const(Ieee32::with_bits(raw)));
        }
        if ty == types::F64 {
            let raw = u64::try_from(bits).map_err(|_| unsupported())?;
            return Ok(self.builder.ins().f64const(Ieee64::with_bits(raw)));
        }
        let imm = to_i64(mask_bits(bits, ty.bytes()))?;
        Ok(self.builder.ins().iconst(ty, imm))
    }

    fn constant_value(&mut self, id: ConstId) -> Lowered<Value> {
        let constant = self.body.constant(id).ok_or_else(unsupported)?;
        let ty = self.layout_type(constant.layout)?;
        let ConstValue::Scalar(ref scalar) = constant.value else {
            return Err(capability_for_generate_construct("scalar-constant"));
        };
        let cloned = scalar.clone();
        self.const_scalar_value(&cloned, ty)
    }

    /// Evaluates an rvalue whose result is one scalar register value.
    pub(super) fn rvalue(&mut self, value: &Rvalue) -> Lowered<Value> {
        match value {
            Rvalue::Use(operand) => self.operand(operand),
            Rvalue::Cast {
                kind,
                operand,
                layout,
            } => self.cast(*kind, operand, *layout),
            Rvalue::Binary { op, left, right } => self.binary(*op, left, right),
            Rvalue::Unary { op, operand } => self.unary_or_metadata(*op, operand),
            Rvalue::ThreadLocalAddress(_) => Err(capability_for_generate_construct("thread-local")),
            Rvalue::AddressOf(_)
            | Rvalue::Aggregate { .. }
            | Rvalue::Repeat { .. }
            | Rvalue::Discriminant(_) => Err(unsupported()),
        }
    }

    fn unary_or_metadata(&mut self, op: UnaryOp, operand: &Operand) -> Lowered<Value> {
        if op == UnaryOp::PtrMetadata {
            return self.ptr_metadata_operand(operand);
        }
        self.unary(op, operand)
    }

    fn ptr_metadata_operand(&mut self, operand: &Operand) -> Lowered<Value> {
        let op_id = self.operand_layout(operand)?;
        if !is_wide_pointer(self.layout_of(op_id)?)? {
            return Err(unsupported());
        }
        self.wide_pointer_word(operand, 8)
    }

    /// `Not` of an unsigned byte has no lowering: its layout does not tell a
    /// `bool` from a `u8`.
    fn unary(&mut self, op: UnaryOp, operand: &Operand) -> Lowered<Value> {
        let value = self.operand(operand)?;
        let ty = self.type_of(value);
        let sign = self.operand_signedness(operand)?;
        match op {
            UnaryOp::Not => self.int_not(value, ty, sign),
            UnaryOp::Neg => self.negate(value, ty),
            UnaryOp::PtrMetadata => Err(unsupported()),
        }
    }

    fn int_not(&mut self, value: Value, ty: Type, sign: Signedness) -> Lowered<Value> {
        let maybe_bool = ty == types::I8 && sign == Signedness::Unsigned;
        if !ty.is_int() || maybe_bool {
            return Err(unsupported());
        }
        Ok(self.builder.ins().bnot(value))
    }

    fn negate(&mut self, value: Value, ty: Type) -> Lowered<Value> {
        if ty.is_int() {
            return Ok(self.builder.ins().ineg(value));
        }
        if ty.is_float() {
            return Ok(self.builder.ins().fneg(value));
        }
        Err(unsupported())
    }

    fn binary(&mut self, op: BinaryOp, left: &Operand, right: &Operand) -> Lowered<Value> {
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

    fn pointee_stride(&self, ptr_operand: &Operand) -> Lowered<u64> {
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
        Ok(match op {
            BinaryOp::Add | BinaryOp::AddUnchecked => self.builder.ins().iadd(lhs, rhs),
            BinaryOp::Sub | BinaryOp::SubUnchecked => self.builder.ins().isub(lhs, rhs),
            BinaryOp::Mul | BinaryOp::MulUnchecked => self.builder.ins().imul(lhs, rhs),
            BinaryOp::Div | BinaryOp::Rem => self.divide(op, lhs, rhs, signedness),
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
