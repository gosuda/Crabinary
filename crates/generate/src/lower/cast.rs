//! Scalar cast lowering.

use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::layout::LayoutId;
use instance::mir::{CastKind, Operand};

use super::value::Signedness;
use super::{Lowered, Lowerer, unsupported};

impl Lowerer<'_> {
    pub(super) fn cast(
        &mut self,
        kind: CastKind,
        operand: &Operand,
        layout: LayoutId,
    ) -> Lowered<Value> {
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
        let wide = self.resize_int(value, types::I64, signedness)?;
        Ok(match signedness {
            Signedness::Signed => self.builder.ins().fcvt_from_sint(to, wide),
            Signedness::Unsigned => self.builder.ins().fcvt_from_uint(to, wide),
        })
    }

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
}
