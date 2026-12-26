//! Operand reads and constants.

use cranelift_codegen::ir::immediates::{Ieee32, Ieee64, Imm64};
use cranelift_codegen::ir::{
    ConstantData, ExternalName, GlobalValueData, InstBuilder, Type, UserExternalName, Value, types,
};
use instance::body::{SymbolId, SymbolKind};
use instance::constant::{ConstId, ConstScalar, ConstValue, RelocTarget};
use instance::layout::{Layout, LayoutId, Repr};
use instance::mir::Operand;
use receipt::capability::capability_for_generate_construct;

use super::memory::{Val, Wide, wide_types};
use super::{Lowered, Lowerer, construct, ensure, pair_types, register_type, unsupported};

impl Lowerer<'_> {
    /// The value of an operand and its layout.
    pub(super) fn operand(&mut self, operand: &Operand) -> Lowered<(Val, LayoutId)> {
        let id = self.operand_layout(operand)?;
        let value = match operand {
            Operand::Copy(place) | Operand::Move(place) => self.read(place)?,
            Operand::Constant(constant) => self.constant(*constant)?,
        };
        Ok((value, id))
    }

    pub(super) fn operand_layout(&self, operand: &Operand) -> Lowered<LayoutId> {
        self.code
            .operand_layout(self.body, operand)
            .ok_or_else(unsupported)
    }

    /// A scalar operand.
    pub(super) fn value(&mut self, operand: &Operand) -> Lowered<Value> {
        self.operand(operand)?
            .0
            .scalar(construct("scalar-constant"))
    }

    fn constant(&mut self, id: ConstId) -> Lowered<Val> {
        let constant = self.body.constant(id).ok_or_else(unsupported)?;
        match &constant.value {
            ConstValue::ZeroSized => Ok(Val::None),
            ConstValue::Scalar(scalar) => self.scalar_constant(scalar, constant.layout),
            ConstValue::Pair(first, second) => self.pair_constant(first, second, constant.layout),
            ConstValue::Indirect { alloc, offset } => {
                let base = self.symbol_address(RelocTarget::Alloc(*alloc), 0)?;
                let address = self.add_offset(base, *offset);
                self.load(address, constant.layout)
            }
            ConstValue::Unresolved { .. } => {
                Err(capability_for_generate_construct("scalar-constant"))
            }
        }
    }

    fn pair_constant(
        &mut self,
        first: &ConstScalar,
        second: &ConstScalar,
        id: LayoutId,
    ) -> Lowered<Val> {
        let layout = self.layout(id)?;
        if let Some(types) = wide_types(layout) {
            ensure(types.as_slice().len() == 2)?;
            return self.wide_constant(types, &[first, second]);
        }
        let parts = pair_types(layout)?;
        let first = self.const_scalar(first, parts.first)?;
        Ok(Val::Pair(first, self.const_scalar(second, parts.second)?))
    }

    /// A scalar constant of a memory layout is its little-endian bytes.
    fn scalar_constant(&mut self, scalar: &ConstScalar, id: LayoutId) -> Lowered<Val> {
        let layout = self.layout(id)?;
        if let Some(types) = wide_types(layout) {
            return self.wide_constant(types, &[scalar]);
        }
        if !matches!(layout.repr, Repr::Memory(_)) {
            let ty = register_type(layout)?;
            return Ok(Val::Scalar(self.const_scalar(scalar, ty)?));
        }
        self.memory_constant(scalar, layout)
    }

    fn memory_constant(&mut self, scalar: &ConstScalar, layout: &Layout) -> Lowered<Val> {
        let bits = u16::try_from(layout.size * 8).map_err(|_| construct("scalar-constant"))?;
        let ty = Type::int(bits).ok_or_else(unsupported)?;
        let value = self.const_scalar(scalar, ty)?;
        let address = self.slot(layout.size, layout.align)?;
        self.store_at(address, value);
        Ok(Val::Memory(address))
    }

    /// A wide vector constant is one 128-bit constant per register, lower lanes
    /// first. Raw bits are zero-extended, so registers past the scalars are zero.
    fn wide_constant(&mut self, types: Wide<Type>, scalars: &[&ConstScalar]) -> Lowered<Val> {
        let zero = ConstScalar::Int(0);
        let mut scalars = scalars.iter().copied();
        types
            .try_map(|_, ty| self.vector_constant(ty, scalars.next().unwrap_or(&zero)))
            .map(Val::Wide)
    }

    fn vector_constant(&mut self, ty: Type, scalar: &ConstScalar) -> Lowered<Value> {
        let ConstScalar::Int(bits) = *scalar else {
            return Err(construct("scalar-constant"));
        };
        let data = ConstantData::from(&bits.to_le_bytes()[..]);
        let handle = self.builder.func.dfg.constants.insert(data);
        Ok(self.builder.ins().vconst(ty, handle))
    }

    fn const_scalar(&mut self, scalar: &ConstScalar, ty: Type) -> Lowered<Value> {
        match *scalar {
            ConstScalar::Int(bits) => self.int_const(ty, bits),
            ConstScalar::Pointer { target, addend } => {
                ensure(ty == types::I64)?;
                self.symbol_address(target, addend)
            }
        }
    }

    /// The constant of a register type with these raw bits.
    pub(super) fn int_const(&mut self, ty: Type, bits: u128) -> Lowered<Value> {
        if ty == types::F32 {
            let raw = u32::try_from(bits).map_err(|_| construct("scalar-constant"))?;
            return Ok(self.builder.ins().f32const(Ieee32::with_bits(raw)));
        }
        if ty == types::F64 {
            let raw = u64::try_from(bits).map_err(|_| construct("scalar-constant"))?;
            return Ok(self.builder.ins().f64const(Ieee64::with_bits(raw)));
        }
        ensure(ty.is_int())?;
        let bytes = bits.to_le_bytes();
        let low = u64::from_le_bytes(
            bytes[..8]
                .try_into()
                .map_err(|_| construct("scalar-constant"))?,
        );
        if ty == types::I128 {
            let high = u64::from_le_bytes(
                bytes[8..]
                    .try_into()
                    .map_err(|_| construct("scalar-constant"))?,
            );
            let low = self.iconst(types::I64, low);
            let high = self.iconst(types::I64, high);
            return Ok(self.builder.ins().iconcat(low, high));
        }
        let mask = u64::MAX >> (64 - ty.bits());
        Ok(self.iconst(ty, low & mask))
    }

    /// The address of an allocation or symbol plus an addend. Allocations are
    /// local to the object; symbols may live in another one.
    pub(super) fn symbol_address(&mut self, target: RelocTarget, addend: i64) -> Lowered<Value> {
        let (namespace, index, colocated) = match target {
            RelocTarget::Alloc(id) => (1, id.0, true),
            RelocTarget::Symbol(id) => {
                self.check_static_symbol(id)?;
                (0, id.0, false)
            }
        };
        let name = self.symbol_name(namespace, index);
        let value = self
            .builder
            .func
            .create_global_value(GlobalValueData::Symbol {
                name,
                offset: Imm64::new(addend),
                colocated,
                tls: false,
            });
        Ok(self.builder.ins().symbol_value(types::I64, value))
    }

    fn check_static_symbol(&self, id: SymbolId) -> Lowered<()> {
        let symbol = self.body.symbol_ref(id).ok_or_else(unsupported)?;
        if symbol.kind == SymbolKind::ThreadLocal {
            return Err(capability_for_generate_construct("thread-local"));
        }
        Ok(())
    }

    fn symbol_name(&mut self, namespace: u32, index: u32) -> ExternalName {
        let name = self
            .builder
            .func
            .declare_imported_user_function(UserExternalName::new(namespace, index));
        ExternalName::user(name)
    }

    /// The address of a `#[thread_local]` static in the current thread.
    pub(super) fn thread_local_address(&mut self, id: SymbolId) -> Lowered<Value> {
        let symbol = self.body.symbol_ref(id).ok_or_else(unsupported)?;
        ensure(symbol.kind == SymbolKind::ThreadLocal)?;
        let name = self.symbol_name(0, id.0);
        let value = self
            .builder
            .func
            .create_global_value(GlobalValueData::Symbol {
                name,
                offset: Imm64::new(0),
                colocated: false,
                tls: true,
            });
        Ok(self.builder.ins().tls_value(types::I64, value))
    }
}
