//! Scalar casts, wide-pointer word extraction and checked overflow binary pairs.

use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::constant::ConstValue;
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

    pub(super) fn cast(
        &mut self,
        kind: CastKind,
        operand: &Operand,
        layout: LayoutId,
    ) -> Lowered<Value> {
        let to = self.layout_type(layout)?;
        if kind == CastKind::PtrToPtr && to == types::I64 {
            let op_id = self.operand_layout(operand)?;
            if is_wide_pointer(self.layout_of(op_id)?)? {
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
        self.store_mem(result, addr0, 0);
        self.store_mem(flag, addr1, 0);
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
}
