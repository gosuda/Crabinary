//! Casts.

use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use instance::layout::LayoutId;
use instance::mir::{CastKind, Operand};

use super::memory::Val;
use super::{Lowered, Lowerer, construct, ensure, register_type};

impl Lowerer<'_> {
    pub(super) fn cast(&mut self, kind: CastKind, operand: &Operand, to: LayoutId) -> Lowered<Val> {
        match kind {
            CastKind::Transmute => self.reinterpret(operand, to),
            CastKind::PtrToPtr => self.pointer_cast(operand, to),
            CastKind::IntToInt
            | CastKind::IntToFloat
            | CastKind::FloatToInt
            | CastKind::FloatToFloat
            | CastKind::FnPtrToPtr
            | CastKind::PtrToAddress
            | CastKind::AddressToPtr => self.scalar_cast(kind, operand, to).map(Val::Scalar),
        }
    }

    pub(super) fn reinterpret(&mut self, operand: &Operand, to: LayoutId) -> Lowered<Val> {
        let (value, from) = self.operand(operand)?;
        ensure(self.layout(from)?.size == self.layout(to)?.size)?;
        let source = self.layout(from)?;
        let target = self.layout(to)?;
        let address = self.slot(source.size, source.align.max(target.align))?;
        self.store(address, from, value)?;
        self.load(address, to)
    }

    /// Thin casts keep the address; a wide source cast to a thin target drops
    /// the metadata. A thin source cannot supply metadata.
    fn pointer_cast(&mut self, operand: &Operand, to: LayoutId) -> Lowered<Val> {
        let (value, from) = self.operand(operand)?;
        let source = self.layout(from)?;
        let target = self.layout(to)?;
        match value {
            Val::Pair(data, _) if target.size < source.size => Ok(Val::Scalar(data)),
            Val::Pair(..) | Val::Scalar(_) if target.size == source.size => Ok(value),
            _ => Err(construct("cast")),
        }
    }

    fn scalar_cast(&mut self, kind: CastKind, operand: &Operand, to: LayoutId) -> Lowered<Value> {
        let signed = self.is_signed(operand)?;
        let value = self.value(operand)?;
        let ty = register_type(self.layout(to)?)?;
        match kind {
            CastKind::IntToInt => self.resize_int(value, ty, signed),
            CastKind::IntToFloat => self.int_to_float(value, ty, signed),
            CastKind::FloatToInt => self.float_to_int(value, ty, to),
            CastKind::FloatToFloat => self.resize_float(value, ty),
            _ => self.same_type(value, ty),
        }
    }

    fn same_type(&self, value: Value, ty: Type) -> Lowered<Value> {
        ensure(self.type_of(value) == ty)?;
        Ok(value)
    }

    fn int_to_float(&mut self, value: Value, to: Type, signed: bool) -> Lowered<Value> {
        ensure(to.is_float() && self.type_of(value).bits() <= 64)?;
        let wide = self.resize_int(value, types::I64, signed)?;
        if signed {
            return Ok(self.builder.ins().fcvt_from_sint(to, wide));
        }
        Ok(self.builder.ins().fcvt_from_uint(to, wide))
    }

    /// Saturating, with NaN as zero, as `as` does.
    fn float_to_int(&mut self, value: Value, to: Type, layout: LayoutId) -> Lowered<Value> {
        ensure(self.type_of(value).is_float() && to.is_int() && to.bits() <= 64)?;
        let signed = self.is_signed_layout(layout)?;
        if signed {
            return Ok(self.builder.ins().fcvt_to_sint_sat(to, value));
        }
        Ok(self.builder.ins().fcvt_to_uint_sat(to, value))
    }

    fn resize_float(&mut self, value: Value, to: Type) -> Lowered<Value> {
        let from = self.type_of(value);
        ensure(from.is_float() && to.is_float())?;
        if from == to {
            return Ok(value);
        }
        if to.bits() > from.bits() {
            return Ok(self.builder.ins().fpromote(to, value));
        }
        Ok(self.builder.ins().fdemote(to, value))
    }
}
