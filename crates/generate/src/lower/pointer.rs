//! Raw memory intrinsics.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, Type, Value, types};
use instance::layout::{Layout, Repr};
use instance::mir::Operand;

use super::intrinsic::{Handler, Intrinsic};
use super::memory::{Val, Wide, wide_types};
use super::{Lowered, Lowerer, construct, ensure, pair_types, register_type, unsupported};

const VOLATILE: MemFlagsData = MemFlagsData::new().with_volatile(true);

pub(super) const HANDLERS: &[(&str, Handler)] = &[
    ("copy_nonoverlapping", |lowerer, call| {
        lowerer.copy_call(call, "memcpy")
    }),
    ("copy", |lowerer, call| lowerer.copy_call(call, "memmove")),
    ("write_bytes", |lowerer, call| lowerer.write_bytes(call)),
    ("volatile_load", |lowerer, call| lowerer.volatile_load(call)),
    ("volatile_store", |lowerer, call| {
        lowerer.volatile_store(call)
    }),
    ("ptr_offset_from", |lowerer, call| {
        lowerer.signed_offset_from(call)
    }),
    ("ptr_offset_from_unsigned", |lowerer, call| {
        lowerer.unsigned_offset_from(call)
    }),
    ("raw_eq", |lowerer, call| lowerer.raw_eq(call)),
    ("ptr_guaranteed_cmp", |lowerer, call| {
        lowerer.pointer_equal(call)
    }),
    ("compare_bytes", |lowerer, call| lowerer.compare_bytes(call)),
    ("typed_swap_nonoverlapping", |lowerer, call| {
        lowerer.swap(call)
    }),
    ("ptr_mask", |lowerer, call| {
        let pointer = lowerer.scalar_argument(call, 0)?;
        let mask = lowerer.scalar_argument(call, 1)?;
        ensure(lowerer.type_of(pointer) == lowerer.type_of(mask))?;
        Ok(Val::Scalar(lowerer.builder.ins().band(pointer, mask)))
    }),
];

impl Lowerer<'_> {
    /// `copy(source, destination, count)` in elements of the source pointee.
    fn copy_call(&mut self, call: &Intrinsic<'_>, routine: &'static str) -> Lowered<Val> {
        let [source, destination, count] = call.args else {
            return Err(construct("memory-access"));
        };
        self.copy_elements([destination, source, count], routine)?;
        Ok(Val::None)
    }

    pub(super) fn copy_elements(
        &mut self,
        [destination, source, count]: [&Operand; 3],
        routine: &'static str,
    ) -> Lowered<()> {
        let size = self.pointee_size(source)?;
        let destination = self.value(destination)?;
        let source = self.value(source)?;
        let count = self.value(count)?;
        self.memory_routine(routine, [destination, source], count, size)
    }

    fn write_bytes(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let [destination, byte, count] = call.args else {
            return Err(construct("memory-access"));
        };
        let size = self.pointee_size(destination)?;
        let destination = self.value(destination)?;
        let byte = self.value(byte)?;
        let byte = self.resize_int(byte, types::I32, false)?;
        let count = self.value(count)?;
        self.memory_routine("memset", [destination, byte], count, size)?;
        Ok(Val::None)
    }

    fn memory_routine(
        &mut self,
        routine: &'static str,
        [destination, second]: [Value; 2],
        count: Value,
        size: u64,
    ) -> Lowered<()> {
        ensure(self.type_of(count) == types::I64)?;
        let size = self.iconst(types::I64, size);
        let bytes = self.builder.ins().imul(count, size);
        let pointer = AbiParam::new(types::I64);
        let second_param = AbiParam::new(self.type_of(second));
        self.call_runtime(
            routine,
            &[pointer, second_param, pointer],
            &[pointer],
            &[destination, second, bytes],
        )?;
        Ok(())
    }

    /// Cranelift never elides an atomic access, and on x86-64 one of at most 64
    /// bits is a plain move. A wider atomic needs `cmpxchg16b`, which writes even
    /// to load, so every other value moves by plain accesses flagged volatile.
    fn volatile_load(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let pointer = self.scalar_argument(call, 0)?;
        let layout = self.layout(call.dest)?;
        match layout.repr {
            Repr::Vector { .. } => self.volatile_vector_load(pointer, layout),
            Repr::ScalarPair(..) => self.volatile_pair_load(pointer, layout),
            Repr::Memory(_) => self.volatile_memory_load(pointer, layout),
            Repr::Scalar(_) => register_type(layout)
                .and_then(|ty| self.volatile_integer_load(ty, pointer))
                .map(Val::Scalar),
        }
    }

    fn volatile_store(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let pointer = self.scalar_argument(call, 0)?;
        let operand = call.args.get(1).ok_or_else(unsupported)?;
        let layout = self.layout(self.operand_layout(operand)?)?;
        let value = self.argument_value(call, 1)?;
        self.volatile_write(pointer, value, layout)?;
        Ok(Val::None)
    }

    fn volatile_write(&mut self, pointer: Value, value: Val, layout: &Layout) -> Lowered<()> {
        match value {
            Val::None => Ok(()),
            Val::Memory(source) => {
                self.volatile_memory_copy(pointer, source, layout);
                Ok(())
            }
            Val::Pair(first, second) => self.volatile_pair_store(pointer, [first, second], layout),
            Val::Scalar(scalar) if !matches!(layout.repr, Repr::Vector { .. }) => {
                self.volatile_integer_store(pointer, scalar)
            }
            value => self.volatile_vector_store(pointer, value),
        }
    }

    fn volatile_integer_load(&mut self, ty: Type, pointer: Value) -> Lowered<Value> {
        ensure(ty.is_int())?;
        if ty.bits() > 64 {
            return Ok(self.volatile_register_load(ty, pointer, 0));
        }
        let flags = MemFlagsData::new();
        Ok(self.builder.ins().atomic_load(ty, flags, pointer))
    }

    fn volatile_integer_store(&mut self, pointer: Value, value: Value) -> Lowered<()> {
        let ty = self.type_of(value);
        ensure(ty.is_int())?;
        if ty.bits() > 64 {
            self.builder.ins().store(VOLATILE, value, pointer, 0);
        } else {
            let flags = MemFlagsData::new();
            self.builder.ins().atomic_store(flags, value, pointer);
        }
        Ok(())
    }

    fn volatile_vector_load(&mut self, pointer: Value, layout: &Layout) -> Lowered<Val> {
        let Some(types) = wide_types(layout) else {
            let ty = register_type(layout)?;
            return Ok(Val::Scalar(self.volatile_register_load(ty, pointer, 0)));
        };
        types
            .try_map(|offset, ty| Ok(self.volatile_register_load(ty, pointer, offset)))
            .map(Val::Wide)
    }

    fn volatile_pair_load(&mut self, pointer: Value, layout: &Layout) -> Lowered<Val> {
        let parts = pair_types(layout)?;
        let first = self.volatile_register_load(parts.first, pointer, 0);
        let second = self.volatile_register_load(parts.second, pointer, parts.offset);
        Ok(Val::Pair(first, second))
    }

    fn volatile_pair_store(
        &mut self,
        pointer: Value,
        [first, second]: [Value; 2],
        layout: &Layout,
    ) -> Lowered<()> {
        let parts = pair_types(layout)?;
        self.builder.ins().store(VOLATILE, first, pointer, 0);
        let at = self.add_offset(pointer, parts.offset);
        self.builder.ins().store(VOLATILE, second, at, 0);
        Ok(())
    }

    fn volatile_memory_load(&mut self, pointer: Value, layout: &Layout) -> Lowered<Val> {
        let slot = self.slot(layout.size, layout.align)?;
        self.volatile_memory_copy(slot, pointer, layout);
        Ok(Val::Memory(slot))
    }

    fn volatile_memory_copy(&mut self, destination: Value, source: Value, layout: &Layout) {
        let align = u8::try_from(layout.align.clamp(1, 8)).unwrap_or(1);
        self.builder.emit_small_memory_copy(
            self.config,
            destination,
            source,
            layout.size,
            align,
            align,
            false,
            VOLATILE,
        );
    }

    fn volatile_register_load(&mut self, ty: Type, pointer: Value, offset: u64) -> Value {
        let at = self.add_offset(pointer, offset);
        self.builder.ins().load(ty, VOLATILE, at, 0)
    }

    fn volatile_vector_store(&mut self, pointer: Value, value: Val) -> Lowered<()> {
        let registers = match value {
            Val::Wide(registers) => registers,
            value => {
                Wide::new(&[value.scalar(construct("memory-access"))?]).ok_or_else(unsupported)?
            }
        };
        registers.try_map(|offset, register| {
            let at = self.add_offset(pointer, offset);
            self.builder.ins().store(VOLATILE, register, at, 0);
            Ok(())
        })?;
        Ok(())
    }

    fn offset_bytes(&mut self, call: &Intrinsic<'_>) -> Lowered<(Value, Value)> {
        let [left, right] = call.args else {
            return Err(construct("memory-access"));
        };
        let size = self.pointee_size(left)?;
        ensure(size > 0)?;
        let left = self.value(left)?;
        let right = self.value(right)?;
        let bytes = self.builder.ins().isub(left, right);
        let size = self.iconst(types::I64, size);
        Ok((bytes, size))
    }

    fn signed_offset_from(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let (bytes, size) = self.offset_bytes(call)?;
        Ok(Val::Scalar(self.builder.ins().sdiv(bytes, size)))
    }

    fn unsigned_offset_from(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let (bytes, size) = self.offset_bytes(call)?;
        Ok(Val::Scalar(self.builder.ins().udiv(bytes, size)))
    }

    fn raw_eq(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let [left, right] = call.args else {
            return Err(construct("memory-access"));
        };
        let size = self.pointee_size(left)?;
        let left = self.value(left)?;
        let right = self.value(right)?;
        let size = self.iconst(types::I64, size);
        let difference = self.memcmp(left, right, size)?;
        let zero = self.iconst(types::I32, 0);
        Ok(Val::Scalar(self.builder.ins().icmp(
            IntCC::Equal,
            difference,
            zero,
        )))
    }

    fn memcmp(&mut self, left: Value, right: Value, size: Value) -> Lowered<Value> {
        let pointer = AbiParam::new(types::I64);
        let results = self.call_runtime(
            "memcmp",
            &[pointer, pointer, pointer],
            &[AbiParam::new(types::I32)],
            &[left, right, size],
        )?;
        results.first().copied().ok_or_else(unsupported)
    }

    fn pointer_equal(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let a = self.scalar_argument(call, 0)?;
        let b = self.scalar_argument(call, 1)?;
        ensure(self.type_of(a) == self.type_of(b))?;
        Ok(Val::Scalar(self.builder.ins().icmp(IntCC::Equal, a, b)))
    }

    fn compare_bytes(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let [left, right, count] = call.args else {
            return Err(construct("memory-access"));
        };
        let left = self.value(left)?;
        let right = self.value(right)?;
        let count = self.value(count)?;
        ensure(self.type_of(count) == types::I64)?;
        let result = self.memcmp(left, right, count)?;
        Ok(Val::Scalar(result))
    }

    fn swap(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let [left, right] = call.args else {
            return Err(construct("memory-access"));
        };
        let size = self.pointee_size(left)?;
        let layout = self.layout(self.operand_layout(left)?)?;
        let pointee = layout.pointee.ok_or_else(unsupported)?;
        let align = self.layout(pointee)?.align;
        let left = self.value(left)?;
        let right = self.value(right)?;
        let spare = self.slot(size, align)?;
        self.copy(spare, left, size, align);
        self.copy(left, right, size, align);
        self.copy(right, spare, size, align);
        Ok(Val::None)
    }
}
