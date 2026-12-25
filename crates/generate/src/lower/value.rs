//! Scalar operands, arithmetic rvalues, pointer offsets and scalar casts.

use cranelift_codegen::ir::condcodes::{FloatCC, IntCC};
use cranelift_codegen::ir::immediates::{Ieee32, Ieee64};
use cranelift_codegen::ir::{InstBuilder, MemFlags, Type, Value, types};
use instance::constant::{ConstId, ConstScalar, ConstValue};
use instance::layout::{Fields, Layout, LayoutId, Repr, Scalar, Tail};
use instance::mir::{BinaryOp, CastKind, Operand, Rvalue, UnaryOp};
use receipt::capability::capability_for_generate_construct;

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

    fn signedness(&self, id: LayoutId) -> Signedness {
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

    pub(super) fn const_scalar_value(
        &mut self,
        scalar: &ConstScalar,
        ty: Type,
    ) -> Lowered<Value> {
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

    /// Reads one 64-bit word (`0` for data address, `8` for metadata) from a wide pointer operand.
    pub(super) fn wide_pointer_word(
        &mut self,
        operand: &Operand,
        byte_offset: i32,
    ) -> Lowered<Value> {
        match operand {
            Operand::Copy(target) | Operand::Move(target) => {
                let addr = place::expect_memory_place(self, target)?;
                Ok(self
                    .builder
                    .ins()
                    .load(types::I64, MemFlags::new(), addr, byte_offset))
            }
            Operand::Constant(id) => {
                let constant = self.body.constant(*id).ok_or_else(unsupported)?;
                let ConstValue::Pair(ref first, ref second) = constant.value else {
                    return Err(capability_for_generate_construct("scalar-constant"));
                };
                let chosen = if byte_offset == 0 {
                    first.clone()
                } else {
                    second.clone()
                };
                self.const_scalar_value(&chosen, types::I64)
            }
        }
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
            Rvalue::Unary { op, operand } => self.unary(*op, operand),
            Rvalue::ThreadLocalAddress(_) => Err(capability_for_generate_construct("thread-local")),
            Rvalue::AddressOf(_)
            | Rvalue::Aggregate { .. }
            | Rvalue::Repeat { .. }
            | Rvalue::Discriminant(_) => Err(unsupported()),
        }
    }

    fn cast(&mut self, kind: CastKind, operand: &Operand, layout: LayoutId) -> Lowered<Value> {
        let to = self.layout_type(layout)?;
        if kind == CastKind::PtrToPtr && to == types::I64 {
            let op_id = self
                .code
                .operand_layout(self.body, operand)
                .ok_or_else(unsupported)?;
            if place::is_wide_pointer(self.layout_of(op_id)?)? {
                return self.wide_pointer_word(operand, 0);
            }
        }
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
        let wide = self.resize_int(value, types::I64, signedness)?;
        Ok(match signedness {
            Signedness::Signed => self.builder.ins().fcvt_from_sint(to, wide),
            Signedness::Unsigned => self.builder.ins().fcvt_from_uint(to, wide),
        })
    }

    /// Saturating conversion; narrow targets have no lowering.
    fn float_to_int(&mut self, value: Value, to: Type, signedness: Signedness) -> Lowered<Value> {
        let wide_target = to == types::I32 || to == types::I64;
        if !self.type_of(value).is_float() || !wide_target {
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
        if op == UnaryOp::PtrMetadata {
            let op_id = self
                .code
                .operand_layout(self.body, operand)
                .ok_or_else(unsupported)?;
            if !place::is_wide_pointer(self.layout_of(op_id)?)? {
                return Err(unsupported());
            }
            return self.wide_pointer_word(operand, 8);
        }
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

    fn pointer_offset(&mut self, left: &Operand, right: &Operand) -> Lowered<Value> {
        let left_id = self
            .code
            .operand_layout(self.body, left)
            .ok_or_else(unsupported)?;
        let pointee_id = self.layout_of(left_id)?.pointee.ok_or_else(unsupported)?;
        let pointee = self.layout_of(pointee_id)?;
        if matches!(pointee.repr, Repr::Memory(Tail::Slice | Tail::TraitObject)) {
            return Err(unsupported());
        }
        let stride = pointee.size;
        let base = self.typed_operand(left, types::I64)?;
        let right_sign = self.operand_signedness(right)?;
        let raw_count = self.operand(right)?;
        let count = self.resize_int(raw_count, types::I64, right_sign)?;
        place::add_scaled_offset(self, base, count, stride)
    }

    /// Lowers `AddWithOverflow`, `SubWithOverflow` or `MulWithOverflow` into `(result, bool)`.
    pub(super) fn overflow_binary(
        &mut self,
        dest_addr: Value,
        dest_id: LayoutId,
        op: BinaryOp,
        left: &Operand,
        right: &Operand,
    ) -> Lowered<()> {
        let Fields::Offsets(ref fields) = self.layout_of(dest_id)?.fields else {
            return Err(unsupported());
        };
        let [first, second] = fields.as_slice() else {
            return Err(unsupported());
        };
        let (off0, off1) = (first.offset, second.offset);
        let signedness = self.operand_signedness(left)?;
        let lhs = self.operand(left)?;
        let rhs = self.operand(right)?;
        if !self.type_of(lhs).is_int() || self.type_of(lhs) != self.type_of(rhs) {
            return Err(unsupported());
        }
        let (result, flag) = self.emit_overflow_op(op, lhs, rhs, signedness)?;
        let addr0 = place::add_const_offset(self, dest_addr, off0)?;
        let addr1 = place::add_const_offset(self, dest_addr, off1)?;
        self.builder.ins().store(MemFlags::new(), result, addr0, 0);
        self.builder.ins().store(MemFlags::new(), flag, addr1, 0);
        Ok(())
    }

    fn emit_overflow_op(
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
        if op == BinaryOp::Cmp {
            return Ok(self.three_way_cmp(lhs, rhs, signedness));
        }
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
