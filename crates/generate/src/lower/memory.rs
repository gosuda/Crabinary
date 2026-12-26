//! Values, local storage and memory access.

use cranelift_codegen::ir::{
    InstBuilder, MemFlagsData, StackSlotData, StackSlotKind, Type, Value, types,
};
use cranelift_frontend::Variable;
use instance::layout::{Layout, LayoutId, Repr};
use receipt::capability::Capability;

use super::types::wide_registers;
use super::{Lowered, Lowerer, construct, ensure, pair_types, register_type, unsupported};

/// The size of one register of a wide vector.
const REGISTER_BYTES: usize = 16;

/// One to four 128-bit registers of a wide vector, lower lanes first. Register
/// `i` sits at byte `16 * i`.
#[derive(Clone, Copy)]
pub(crate) struct Wide<T> {
    registers: [T; 4],
    count: u8,
}

impl<T: Copy> Wide<T> {
    pub(crate) fn new(registers: &[T]) -> Option<Self> {
        let count = u8::try_from(registers.len()).ok()?;
        let mut all = [*registers.first()?; 4];
        all.get_mut(..registers.len())?.copy_from_slice(registers);
        Some(Wide {
            registers: all,
            count,
        })
    }

    pub(crate) fn as_slice(&self) -> &[T] {
        &self.registers[..usize::from(self.count)]
    }

    /// Maps every register in order; `map` also gets its byte offset.
    pub(super) fn try_map<U: Copy>(
        self,
        mut map: impl FnMut(u64, T) -> Lowered<U>,
    ) -> Lowered<Wide<U>> {
        let [first, ..] = self.registers;
        let mut registers = [map(0, first)?; 4];
        let rest = (0..).step_by(REGISTER_BYTES).zip(self.registers);
        let rest = rest.zip(&mut registers).take(usize::from(self.count));
        for ((offset, register), slot) in rest.skip(1) {
            *slot = map(offset, register)?;
        }
        Ok(Wide {
            registers,
            count: self.count,
        })
    }
}

/// The register types of a vector layout of 129 to 512 bits.
pub(super) fn wide_types(layout: &Layout) -> Option<Wide<Type>> {
    wide_registers(layout).map(|(registers, count)| Wide { registers, count })
}

/// A value of one layout.
#[derive(Clone, Copy)]
pub(crate) enum Val {
    None,
    Scalar(Value),
    /// A scalar pair.
    Pair(Value, Value),
    /// The registers of a wide vector.
    Wide(Wide<Value>),
    /// The address of a value that lives in memory.
    Memory(Value),
}

/// The storage of one local.
#[derive(Clone, Copy)]
pub(crate) enum Local {
    Scalar(Variable),
    /// A scalar pair.
    Pair(Variable, Variable),
    /// The registers of a wide vector.
    Wide(Wide<Variable>),
    /// The address of the local.
    Memory(Value),
}

impl Val {
    pub(super) fn scalar(self, capability: Capability) -> Lowered<Value> {
        match self {
            Val::Scalar(value) => Ok(value),
            _ => Err(capability),
        }
    }

    pub(super) fn pair(self, capability: Capability) -> Lowered<(Value, Value)> {
        match self {
            Val::Pair(first, second) => Ok((first, second)),
            _ => Err(capability),
        }
    }

    pub(super) fn wide(self, capability: Capability) -> Lowered<Wide<Value>> {
        match self {
            Val::Wide(registers) => Ok(registers),
            _ => Err(capability),
        }
    }
}

impl<'a> Lowerer<'a> {
    pub(super) fn layout(&self, id: LayoutId) -> Lowered<&'a Layout> {
        self.body.layouts.get(id).ok_or_else(unsupported)
    }

    pub(super) fn iconst(&mut self, ty: cranelift_codegen::ir::Type, value: u64) -> Value {
        let imm = i64::from_ne_bytes(value.to_ne_bytes());
        self.builder.ins().iconst(ty, imm)
    }

    pub(super) fn add_offset(&mut self, address: Value, offset: u64) -> Value {
        if offset == 0 {
            return address;
        }
        let offset = self.iconst(types::I64, offset);
        self.builder.ins().iadd(address, offset)
    }

    pub(super) fn load_as(&mut self, ty: cranelift_codegen::ir::Type, address: Value) -> Value {
        self.builder.ins().load(ty, MemFlagsData::new(), address, 0)
    }

    pub(super) fn store_at(&mut self, address: Value, value: Value) {
        self.builder
            .ins()
            .store(MemFlagsData::new(), value, address, 0);
    }

    pub(super) fn load(&mut self, address: Value, id: LayoutId) -> Lowered<Val> {
        let layout = self.layout(id)?;
        if layout.size == 0 {
            return Ok(Val::None);
        }
        if let Some(types) = wide_types(layout) {
            return self.load_wide(address, types);
        }
        match layout.repr {
            Repr::Scalar(_) | Repr::Vector { .. } => {
                let ty = register_type(layout)?;
                Ok(Val::Scalar(self.load_as(ty, address)))
            }
            Repr::ScalarPair(..) => self.load_pair(address, layout),
            Repr::Memory(_) => Ok(Val::Memory(address)),
        }
    }

    fn load_pair(&mut self, address: Value, layout: &Layout) -> Lowered<Val> {
        let parts = pair_types(layout)?;
        let first = self.load_as(parts.first, address);
        let second = self.add_offset(address, parts.offset);
        Ok(Val::Pair(first, self.load_as(parts.second, second)))
    }

    fn load_wide(&mut self, address: Value, types: Wide<Type>) -> Lowered<Val> {
        types
            .try_map(|offset, ty| {
                let at = self.add_offset(address, offset);
                Ok(self.load_as(ty, at))
            })
            .map(Val::Wide)
    }

    fn store_wide(&mut self, address: Value, layout: &Layout, value: Wide<Value>) -> Lowered<()> {
        let types = wide_types(layout).ok_or_else(unsupported)?;
        ensure(types.count == value.count)?;
        value.try_map(|offset, register| {
            let ty = self.builder.func.dfg.value_type(register);
            ensure(types.as_slice().first() == Some(&ty))?;
            let at = self.add_offset(address, offset);
            self.store_at(at, register);
            Ok(())
        })?;
        Ok(())
    }

    pub(super) fn store(&mut self, address: Value, id: LayoutId, value: Val) -> Lowered<()> {
        let layout = self.layout(id)?;
        match value {
            Val::None => Ok(()),
            Val::Scalar(value) => {
                let ty = register_type(layout)?;
                ensure(self.builder.func.dfg.value_type(value) == ty)?;
                self.store_at(address, value);
                Ok(())
            }
            Val::Pair(first, second) => {
                let parts = pair_types(layout)?;
                self.store_at(address, first);
                let at = self.add_offset(address, parts.offset);
                self.store_at(at, second);
                Ok(())
            }
            Val::Wide(registers) => self.store_wide(address, layout, registers),
            Val::Memory(source) => {
                self.copy(address, source, layout.size, layout.align);
                Ok(())
            }
        }
    }

    /// Copies `size` bytes; the ranges may overlap.
    pub(super) fn copy(&mut self, destination: Value, source: Value, size: u64, align: u64) {
        let align = u8::try_from(align.clamp(1, 8)).unwrap_or(1);
        self.builder.emit_small_memory_copy(
            self.config,
            destination,
            source,
            size,
            align,
            align,
            false,
            MemFlagsData::new(),
        );
    }

    /// The address of a fresh stack slot. Cranelift aligns slots to at most
    /// 16 bytes, so a larger alignment rounds the address up.
    pub(super) fn slot(&mut self, size: u64, align: u64) -> Lowered<Value> {
        let align = align.max(1);
        let extra = if align > 16 { align } else { 0 };
        let size = u32::try_from(size.max(1) + extra).map_err(|_| construct("memory-access"))?;
        let shift =
            u8::try_from(align.min(16).trailing_zeros()).map_err(|_| construct("memory-access"))?;
        let data = StackSlotData::new(StackSlotKind::ExplicitSlot, size, shift);
        let slot = self.builder.create_sized_stack_slot(data);
        let address = self.builder.ins().stack_addr(types::I64, slot, 0);
        if extra == 0 {
            return Ok(address);
        }
        let biased = self.add_offset(address, align - 1);
        let mask = self.iconst(types::I64, !(align - 1));
        Ok(self.builder.ins().band(biased, mask))
    }

    /// A fresh slot that holds a copy of the value.
    pub(super) fn spill(&mut self, value: Val, id: LayoutId) -> Lowered<Value> {
        let layout = self.layout(id)?;
        let address = self.slot(layout.size, layout.align)?;
        self.store(address, id, value)?;
        Ok(address)
    }
}
