//! Raw memory intrinsics.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{AbiParam, InstBuilder, MemFlagsData, Value, types};
use instance::mir::Operand;

use super::intrinsic::{Handler, Intrinsic};
use super::memory::Val;
use super::{Lowered, Lowerer, ensure, register_type, unsupported};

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
            return Err(unsupported());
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
            return Err(unsupported());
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

    /// Cranelift has no volatile flag; atomic accesses are never elided and
    /// are plain moves on x86-64.
    fn volatile_load(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let pointer = self.scalar_argument(call, 0)?;
        let ty = register_type(self.layout(call.dest)?)?;
        ensure(ty.is_int() && ty.bits() <= 64)?;
        let value = self
            .builder
            .ins()
            .atomic_load(ty, MemFlagsData::new(), pointer);
        Ok(Val::Scalar(value))
    }

    fn volatile_store(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let pointer = self.scalar_argument(call, 0)?;
        let value = self.scalar_argument(call, 1)?;
        let ty = self.type_of(value);
        ensure(ty.is_int() && ty.bits() <= 64)?;
        self.builder
            .ins()
            .atomic_store(MemFlagsData::new(), value, pointer);
        Ok(Val::None)
    }

    fn offset_bytes(&mut self, call: &Intrinsic<'_>) -> Lowered<(Value, Value)> {
        let [left, right] = call.args else {
            return Err(unsupported());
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
            return Err(unsupported());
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
            return Err(unsupported());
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
            return Err(unsupported());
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
