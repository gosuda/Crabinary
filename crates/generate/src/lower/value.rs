//! Scalar operands, full-width constants and unary operations.

use cranelift_codegen::ir::immediates::{Ieee32, Ieee64, Imm64};
use cranelift_codegen::ir::{
    ExternalName, GlobalValueData, InstBuilder, Type, UserExternalName, Value, types,
};
use instance::body::SymbolKind;
use instance::constant::{ConstId, ConstScalar, ConstValue, RelocTarget};
use instance::layout::{Layout, LayoutId, Repr, Scalar};
use instance::mir::{Operand, Rvalue, UnaryOp};
use receipt::capability::capability_for_generate_construct;
use target_lexicon::{Architecture, BinaryFormat};

use super::locals::is_wide_pointer;
use super::{ALLOCATION_NAMESPACE, Lowered, Lowerer, memory, place, unsupported};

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

impl<'a> Lowerer<'a> {
    pub(super) fn layout_of(&self, id: LayoutId) -> Lowered<&'a Layout> {
        self.body.layouts.get(id).ok_or_else(unsupported)
    }

    pub(super) fn type_of(&self, value: Value) -> Type {
        self.builder.func.dfg.value_type(value)
    }

    pub(super) fn layout_type(&self, id: LayoutId) -> Lowered<Type> {
        let layout = self.layout_of(id)?;
        super::vector::register_type(layout)
    }

    /// Reads a scalar operand from a place or constant.
    pub(super) fn operand(&mut self, operand: &Operand) -> Lowered<Value> {
        match operand {
            Operand::Copy(src) | Operand::Move(src) => place::read_scalar_place(self, src),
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

    pub(super) fn const_scalar_value(&mut self, val: &ConstScalar, ty: Type) -> Lowered<Value> {
        match val {
            ConstScalar::Int(bits) => match ty {
                types::F32 => self.f32_constant(*bits),
                types::F64 => self.f64_constant(*bits),
                _ => self.int_constant(*bits, ty),
            },
            ConstScalar::Pointer { target, addend } => self.pointer_constant(*target, *addend, ty),
        }
    }

    fn pointer_constant(&mut self, target: RelocTarget, addend: i64, ty: Type) -> Lowered<Value> {
        if ty != types::I64 {
            return Err(unsupported());
        }
        match target {
            RelocTarget::Symbol(id) => self.symbol_pointer_constant(id, addend),
            RelocTarget::Alloc(id) => self.allocation_pointer_constant(id, addend),
        }
    }

    fn symbol_pointer_constant(
        &mut self,
        id: instance::body::SymbolId,
        addend: i64,
    ) -> Lowered<Value> {
        let symbol = self.body.symbol_ref(id).ok_or_else(unsupported)?;
        if symbol.kind == SymbolKind::ThreadLocal {
            return self.thread_local_value(id, addend);
        }
        if symbol.weak {
            return Err(unsupported());
        }
        Ok(self.pointer_global_value(UserExternalName::new(0, id.0), addend))
    }

    fn tls_target(&self) -> bool {
        if matches!(
            self.target_triple.architecture,
            Architecture::X86_64 | Architecture::Aarch64(_)
        ) && self.target_triple.binary_format == BinaryFormat::Elf
        {
            return true;
        }
        if matches!(
            self.target_triple.architecture,
            Architecture::X86_64 | Architecture::Aarch64(_)
        ) && self.target_triple.binary_format == BinaryFormat::Macho
        {
            return true;
        }
        self.target_triple.architecture == Architecture::X86_64
            && self.target_triple.binary_format == BinaryFormat::Coff
    }

    fn thread_local_value(&mut self, id: instance::body::SymbolId, addend: i64) -> Lowered<Value> {
        let symbol = self.body.symbol_ref(id).ok_or_else(unsupported)?;
        if symbol.kind != SymbolKind::ThreadLocal || !self.tls_target() {
            return Err(capability_for_generate_construct("thread-local"));
        }
        if symbol.weak {
            return Err(unsupported());
        }
        let name = self
            .builder
            .func
            .declare_imported_user_function(UserExternalName::new(0, id.0));
        let global = self.builder.create_global_value(GlobalValueData::Symbol {
            name: ExternalName::user(name),
            offset: Imm64::new(0),
            colocated: false,
            tls: true,
        });
        let base = self.builder.ins().tls_value(types::I64, global);
        if addend == 0 {
            return Ok(base);
        }
        let offset = self.builder.ins().iconst(types::I64, addend);
        Ok(self.builder.ins().iadd(base, offset))
    }

    fn allocation_pointer_constant(
        &mut self,
        id: instance::constant::AllocId,
        addend: i64,
    ) -> Lowered<Value> {
        self.body.allocation(id).ok_or_else(unsupported)?;
        Ok(self.pointer_global_value(UserExternalName::new(ALLOCATION_NAMESPACE, id.0), addend))
    }

    fn pointer_global_value(&mut self, name: UserExternalName, addend: i64) -> Value {
        let name = self.builder.func.declare_imported_user_function(name);
        let relocation_addend = i32::try_from(addend).map_or(0, i64::from);
        let global = self.builder.create_global_value(GlobalValueData::Symbol {
            name: ExternalName::user(name),
            offset: Imm64::new(relocation_addend),
            colocated: false,
            tls: false,
        });
        let base = self.builder.ins().symbol_value(types::I64, global);
        if relocation_addend == addend {
            return base;
        }
        let offset = self.builder.ins().iconst(types::I64, addend);
        self.builder.ins().iadd(base, offset)
    }

    fn constant_value(&mut self, id: ConstId) -> Lowered<Value> {
        let constant = self.body.constant(id).ok_or_else(unsupported)?;
        if matches!(self.layout_of(constant.layout)?.repr, Repr::Vector { .. }) {
            return super::vector::constant(self, constant);
        }
        let ty = self.layout_type(constant.layout)?;
        match &constant.value {
            ConstValue::Scalar(scalar) => self.const_scalar_value(scalar, ty),
            ConstValue::Indirect { alloc, offset } => {
                memory::constant::read_scalar_constant(self, *alloc, *offset, ty)
            }
            _ => Err(capability_for_generate_construct("scalar-constant")),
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

    /// Evaluates an rvalue whose result is one scalar register value.
    pub(super) fn rvalue(&mut self, value: &Rvalue) -> Lowered<Value> {
        match value {
            Rvalue::Use(operand) => self.operand(operand),
            Rvalue::Binary { op, left, right } => self.binary(*op, left, right),
            Rvalue::Unary { op, operand } => self.unary_or_metadata(*op, operand),
            Rvalue::ThreadLocalAddress(id) => self.thread_local_value(*id, 0),
            Rvalue::AddressOf(_)
            | Rvalue::Cast { .. }
            | Rvalue::Aggregate { .. }
            | Rvalue::Repeat { .. }
            | Rvalue::Discriminant(_)
            | Rvalue::WidePointer { .. } => Err(unsupported()),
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

    fn unary(&mut self, op: UnaryOp, operand: &Operand) -> Lowered<Value> {
        let value = self.operand(operand)?;
        let ty = self.type_of(value);
        match op {
            UnaryOp::Not => self.int_not(value, ty, operand),
            UnaryOp::Neg => self.negate(value, ty),
            UnaryOp::PtrMetadata => Err(unsupported()),
        }
    }

    fn int_not(&mut self, value: Value, ty: Type, operand: &Operand) -> Lowered<Value> {
        let layout = self.layout_of(self.operand_layout(operand)?)?;
        if layout.repr == Repr::Scalar(Scalar::Bool) {
            return Ok(self.builder.ins().bxor_imm_u(value, 1));
        }
        if !ty.is_int() {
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
