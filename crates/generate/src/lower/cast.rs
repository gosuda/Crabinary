//! Scalar casts, wide-pointer word extraction and checked overflow binary pairs.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::constant::{ConstId, ConstValue};
use instance::layout::{Fields, LayoutId};
use instance::mir::{BinaryOp, CastKind, Operand};
use receipt::capability::capability_for_generate_construct;

use super::locals::is_wide_pointer;
use super::value::Signedness;
use super::{Lowered, Lowerer, place, unsupported};

impl Lowerer<'_> {
    /// Reads one 64-bit word (`0` for data address, `8` for metadata) from a wide pointer operand.
    pub(super) fn wide_pointer_word(
        &mut self,
        operand: &Operand,
        byte_offset: i32,
    ) -> Lowered<Value> {
        match operand {
            Operand::Copy(target) | Operand::Move(target) => {
                let addr = place::expect_memory_place(self, target)?;
                Ok(self.load_mem(types::I64, addr, byte_offset))
            }
            Operand::Constant(id) => self.const_pair_word(*id, byte_offset),
        }
    }

    fn const_pair_word(&mut self, id: ConstId, byte_offset: i32) -> Lowered<Value> {
        let constant = self.body.constant(id).ok_or_else(unsupported)?;
        let ConstValue::Pair(first, second) = &constant.value else {
            return Err(capability_for_generate_construct("scalar-constant"));
        };
        let chosen = if byte_offset == 0 {
            first.clone()
        } else {
            second.clone()
        };
        self.const_scalar_value(&chosen, types::I64)
    }

    fn try_wide_to_thin_ptr(
        &mut self,
        kind: CastKind,
        operand: &Operand,
        to: Type,
    ) -> Lowered<Option<Value>> {
        if kind != CastKind::PtrToPtr || to != types::I64 {
            return Ok(None);
        }
        let op_id = self.operand_layout(operand)?;
        if !is_wide_pointer(self.layout_of(op_id)?)? {
            return Ok(None);
        }
        self.wide_pointer_word(operand, 0).map(Some)
    }

    pub(super) fn cast(
        &mut self,
        kind: CastKind,
        operand: &Operand,
        layout: LayoutId,
    ) -> Lowered<Value> {
        let to = self.layout_type(layout)?;
        if let Some(thin) = self.try_wide_to_thin_ptr(kind, operand, to)? {
            return Ok(thin);
        }
        let value = self.operand(operand)?;
        match kind {
            CastKind::IntToInt | CastKind::IntToFloat => {
                self.cast_from_int(kind, value, operand, to)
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

    fn cast_from_int(
        &mut self,
        kind: CastKind,
        value: Value,
        operand: &Operand,
        to: Type,
    ) -> Lowered<Value> {
        let signedness = self.operand_signedness(operand)?;
        if kind == CastKind::IntToInt {
            return self.resize_int(value, to, signedness);
        }
        self.int_to_float(value, to, signedness)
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

    fn pair_field_offsets(&self, dest_id: LayoutId) -> Lowered<(u64, u64)> {
        let Fields::Offsets(fields) = &self.layout_of(dest_id)?.fields else {
            return Err(unsupported());
        };
        let [first, second] = fields.as_slice() else {
            return Err(unsupported());
        };
        Ok((first.offset, second.offset))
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
        let offsets = self.pair_field_offsets(dest_id)?;
        let signedness = self.operand_signedness(left)?;
        let lhs = self.operand(left)?;
        let rhs = self.operand(right)?;
        if !self.type_of(lhs).is_int() || self.type_of(lhs) != self.type_of(rhs) {
            return Err(unsupported());
        }
        let pair = self.emit_overflow_op(op, lhs, rhs, signedness)?;
        self.store_overflow_pair(dest_addr, offsets, pair)
    }

    fn store_overflow_pair(
        &mut self,
        dest_addr: Value,
        offsets: (u64, u64),
        pair: (Value, Value),
    ) -> Lowered<()> {
        let addr0 = place::add_const_offset(self, dest_addr, offsets.0)?;
        let addr1 = place::add_const_offset(self, dest_addr, offsets.1)?;
        self.store_mem(pair.0, addr0, 0);
        self.store_mem(pair.1, addr1, 0);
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
            (BinaryOp::MulWithOverflow, _) if self.type_of(lhs) == types::I128 => {
                self.i128_mul_overflow(lhs, rhs, signedness)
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

    fn i128_mul_overflow(
        &mut self,
        lhs: Value,
        rhs: Value,
        signedness: Signedness,
    ) -> (Value, Value) {
        let lhs = self.builder.ins().isplit(lhs);
        let rhs = self.builder.ins().isplit(rhs);
        if signedness == Signedness::Unsigned {
            let (res, ovf) = self.u128_mul_parts(lhs, rhs);
            return (self.builder.ins().iconcat(res.0, res.1), ovf);
        }
        let zero = self.builder.ins().iconst(types::I64, 0);
        let neg_lhs = self.builder.ins().icmp(IntCC::SignedLessThan, lhs.1, zero);
        let neg_rhs = self.builder.ins().icmp(IntCC::SignedLessThan, rhs.1, zero);
        let abs_lhs = self.negate_i128_if(lhs, neg_lhs);
        let abs_rhs = self.negate_i128_if(rhs, neg_rhs);
        let (abs_product, u_ovf) = self.u128_mul_parts(abs_lhs, abs_rhs);
        let result_negative = self.builder.ins().bxor(neg_lhs, neg_rhs);
        let res = self.negate_i128_if(abs_product, result_negative);
        let ovf = self.signed_mul_overflow_flag(abs_product, result_negative, u_ovf);
        (self.builder.ins().iconcat(res.0, res.1), ovf)
    }

    fn u128_mul_parts(
        &mut self,
        lhs: (Value, Value),
        rhs: (Value, Value),
    ) -> ((Value, Value), Value) {
        let lo = self.builder.ins().imul(lhs.0, rhs.0);
        let hi0 = self.builder.ins().umulhi(lhs.0, rhs.0);
        let (cross1, ovf1) = self.builder.ins().umul_overflow(lhs.1, rhs.0);
        let (cross2, ovf2) = self.builder.ins().umul_overflow(lhs.0, rhs.1);
        let (hi1, carry1) = self.builder.ins().uadd_overflow(hi0, cross1);
        let (hi, carry2) = self.builder.ins().uadd_overflow(hi1, cross2);
        let zero = self.builder.ins().iconst(types::I64, 0);
        let lhs_hi_nz = self.builder.ins().icmp(IntCC::NotEqual, lhs.1, zero);
        let rhs_hi_nz = self.builder.ins().icmp(IntCC::NotEqual, rhs.1, zero);
        let both_hi_nz = self.builder.ins().band(lhs_hi_nz, rhs_hi_nz);
        let cross_ovf = self.builder.ins().bor(ovf1, ovf2);
        let carry_ovf = self.builder.ins().bor(carry1, carry2);
        let partial_ovf = self.builder.ins().bor(cross_ovf, carry_ovf);
        let ovf = self.builder.ins().bor(both_hi_nz, partial_ovf);
        ((lo, hi), ovf)
    }

    fn negate_i128_if(&mut self, value: (Value, Value), cond: Value) -> (Value, Value) {
        let one = self.builder.ins().iconst(types::I64, 1);
        let inv_lo = self.builder.ins().bnot(value.0);
        let (neg_lo, carry) = self.builder.ins().uadd_overflow(inv_lo, one);
        let carry64 = self.builder.ins().uextend(types::I64, carry);
        let inv_hi = self.builder.ins().bnot(value.1);
        let neg_hi = self.builder.ins().iadd(inv_hi, carry64);
        let lo = self.builder.ins().select(cond, neg_lo, value.0);
        let hi = self.builder.ins().select(cond, neg_hi, value.1);
        (lo, hi)
    }

    fn signed_mul_overflow_flag(
        &mut self,
        abs_product: (Value, Value),
        result_negative: Value,
        u_ovf: Value,
    ) -> Value {
        let zero = self.builder.ins().iconst(types::I64, 0);
        let u64_max = self.builder.ins().iconst(types::I64, -1);
        let i64_max = self.builder.ins().iconst(types::I64, i64::MAX);
        let i64_min = self.builder.ins().iconst(types::I64, i64::MIN);
        let max_hi = self.builder.ins().select(result_negative, i64_min, i64_max);
        let max_lo = self.builder.ins().select(result_negative, zero, u64_max);
        let hi_gt = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThan, abs_product.1, max_hi);
        let hi_eq = self.builder.ins().icmp(IntCC::Equal, abs_product.1, max_hi);
        let lo_gt = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedGreaterThan, abs_product.0, max_lo);
        let lo_ovf = self.builder.ins().band(hi_eq, lo_gt);
        let mag_ovf = self.builder.ins().bor(hi_gt, lo_ovf);
        self.builder.ins().bor(u_ovf, mag_ovf)
    }
}
