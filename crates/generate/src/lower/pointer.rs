//! Raw memory, pointer and volatile intrinsic operations.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{InstBuilder, MemFlagsData, Type, Value, types};
use instance::layout::{LayoutId, Repr, Tail};
use instance::mir::{Operand, Place};
use receipt::capability::{Capability, capability_for_generate_construct};

use super::builtins::{runtime, unit};
use super::terminator::CallSite;
use super::value::Signedness;
use super::{
    Lowered, Lowerer, bulk, memory, place, scalar_value_type, temporary_memory_address, unsupported,
};

const VOLATILE: MemFlagsData = MemFlagsData::new().with_volatile(true);

fn memory_access() -> Capability {
    capability_for_generate_construct("memory-access")
}

pub(super) fn call(lowerer: &mut Lowerer<'_>, name: &str, site: &CallSite<'_>) -> Lowered<()> {
    match (name, site.args) {
        ("volatile_load", [ptr]) => {
            let addr = lowerer.typed_operand(ptr, types::I64)?;
            volatile_load(lowerer, addr, site.destination)
        }
        ("volatile_store", [ptr, value]) => {
            unit(lowerer, site.destination)?;
            let addr = lowerer.typed_operand(ptr, types::I64)?;
            volatile_store(lowerer, addr, value)
        }
        ("copy_nonoverlapping" | "copy" | "write_bytes" | "typed_swap_nonoverlapping", _) => {
            unit(lowerer, site.destination)?;
            transfer(lowerer, name, site.args)
        }
        _ => {
            let value = pointer_value(lowerer, name, site.args)?;
            place::write_scalar_place(lowerer, site.destination, value)
        }
    }
}

fn transfer(lowerer: &mut Lowerer<'_>, name: &str, args: &[Operand]) -> Lowered<()> {
    match (name, args) {
        ("copy_nonoverlapping", [src, dst, count]) => {
            bulk::copy_non_overlapping(lowerer, src, dst, count)
        }
        ("copy", [src, dst, count]) => {
            let src = lowerer.typed_operand(src, types::I64)?;
            memory_routine(lowerer, "memmove", [dst, count], src)
        }
        ("write_bytes", [dst, byte, count]) => {
            let byte = lowerer.typed_operand(byte, types::I8)?;
            let byte = lowerer.resize_int(byte, types::I32, Signedness::Unsigned)?;
            memory_routine(lowerer, "memset", [dst, count], byte)
        }
        ("typed_swap_nonoverlapping", [left, right]) => swap(lowerer, left, right),
        _ => Err(memory_access()),
    }
}

fn memory_routine(
    lowerer: &mut Lowerer<'_>,
    routine: &str,
    [dst, count]: [&Operand; 2],
    value: Value,
) -> Lowered<()> {
    let size = lowerer.pointee_stride(dst)?;
    if size == 0 {
        return Ok(());
    }
    let dst = lowerer.typed_operand(dst, types::I64)?;
    let count = lowerer.typed_operand(count, types::I64)?;
    let scale = place::iconst_u64(lowerer, size)?;
    let bytes = lowerer.builder.ins().imul(count, scale);
    runtime(lowerer, routine, [dst, value, bytes], types::I64)?;
    Ok(())
}

fn swap(lowerer: &mut Lowerer<'_>, left: &Operand, right: &Operand) -> Lowered<()> {
    let size = lowerer.pointee_stride(left)?;
    if size == 0 {
        return Ok(());
    }
    let left = lowerer.typed_operand(left, types::I64)?;
    let right = lowerer.typed_operand(right, types::I64)?;
    let spare = temporary_memory_address(lowerer, size, 8)?;
    bulk::copy_bytes(lowerer, left, spare, size)?;
    bulk::copy_bytes(lowerer, right, left, size)?;
    bulk::copy_bytes(lowerer, spare, right, size)
}

fn pointer_value(lowerer: &mut Lowerer<'_>, name: &str, args: &[Operand]) -> Lowered<Value> {
    match (name, args) {
        ("vtable_size" | "vtable_align", [vtable]) => {
            let addr = lowerer.typed_operand(vtable, types::I64)?;
            let offset = if name == "vtable_size" { 8 } else { 16 };
            Ok(lowerer.load_mem(types::I64, addr, offset))
        }
        ("compare_bytes", [left, right, count]) => {
            let count = lowerer.typed_operand(count, types::I64)?;
            memcmp(lowerer, left, right, count)
        }
        ("raw_eq", [left, right]) => raw_eq(lowerer, left, right),
        _ => pointer_binary(lowerer, name, args),
    }
}

fn raw_eq(lowerer: &mut Lowerer<'_>, left: &Operand, right: &Operand) -> Lowered<Value> {
    let size = lowerer.pointee_stride(left)?;
    let count = place::iconst_u64(lowerer, size)?;
    let diff = memcmp(lowerer, left, right, count)?;
    let zero = lowerer.builder.ins().iconst(types::I32, 0);
    Ok(lowerer.builder.ins().icmp(IntCC::Equal, diff, zero))
}

fn memcmp(
    lowerer: &mut Lowerer<'_>,
    left: &Operand,
    right: &Operand,
    count: Value,
) -> Lowered<Value> {
    let a = lowerer.typed_operand(left, types::I64)?;
    let b = lowerer.typed_operand(right, types::I64)?;
    runtime(lowerer, "memcmp", [a, b, count], types::I32)
}

fn pointer_binary(lowerer: &mut Lowerer<'_>, name: &str, args: &[Operand]) -> Lowered<Value> {
    if !matches!(
        name,
        "ptr_guaranteed_cmp" | "ptr_mask" | "ptr_offset_from" | "ptr_offset_from_unsigned"
    ) {
        return Err(unsupported());
    }
    let [left, right] = args else {
        return Err(unsupported());
    };
    let a = lowerer.typed_operand(left, types::I64)?;
    let b = lowerer.typed_operand(right, types::I64)?;
    match name {
        "ptr_guaranteed_cmp" => Ok(lowerer.builder.ins().icmp(IntCC::Equal, a, b)),
        "ptr_mask" => Ok(lowerer.builder.ins().band(a, b)),
        "ptr_offset_from" | "ptr_offset_from_unsigned" => {
            let size = lowerer.pointee_stride(left)?;
            offset_from(lowerer, name, [a, b], size)
        }
        _ => Err(unsupported()),
    }
}

fn offset_from(
    lowerer: &mut Lowerer<'_>,
    name: &str,
    [left, right]: [Value; 2],
    size: u64,
) -> Lowered<Value> {
    if size == 0 {
        return Err(memory_access());
    }
    let bytes = lowerer.builder.ins().isub(left, right);
    let stride = place::iconst_u64(lowerer, size)?;
    if name == "ptr_offset_from_unsigned" {
        Ok(lowerer.builder.ins().udiv(bytes, stride))
    } else {
        Ok(lowerer.builder.ins().sdiv(bytes, stride))
    }
}

pub(super) fn volatile_load(
    lowerer: &mut Lowerer<'_>,
    pointer: Value,
    destination: &Place,
) -> Lowered<()> {
    let id = lowerer.place_layout(destination)?;
    let layout = lowerer.layout_of(id)?;
    if layout.size == 0 {
        return Ok(());
    }
    match layout.repr {
        Repr::Scalar(scalar) => {
            let ty = scalar_value_type(scalar)?;
            let value = lowerer.builder.ins().load(ty, VOLATILE, pointer, 0);
            place::write_scalar_place(lowerer, destination, value)
        }
        Repr::ScalarPair(..) => load_pair(lowerer, pointer, destination, id),
        Repr::Memory(Tail::Sized) | Repr::Vector { .. } => {
            let dest = place::expect_memory_place(lowerer, destination)?;
            volatile_copy(
                lowerer,
                [pointer, dest],
                id,
                [VOLATILE, MemFlagsData::new()],
            )
        }
        Repr::Memory(_) => Err(memory_access()),
    }
}

pub(super) fn volatile_store(
    lowerer: &mut Lowerer<'_>,
    pointer: Value,
    operand: &Operand,
) -> Lowered<()> {
    let id = lowerer.operand_layout(operand)?;
    let layout = lowerer.layout_of(id)?;
    if layout.size == 0 {
        return Ok(());
    }
    match layout.repr {
        Repr::Scalar(_) => {
            let value = lowerer.operand(operand)?;
            lowerer.builder.ins().store(VOLATILE, value, pointer, 0);
            Ok(())
        }
        Repr::ScalarPair(..) => store_pair(lowerer, pointer, operand, id),
        Repr::Memory(Tail::Sized) | Repr::Vector { .. } => {
            let src = operand_address(lowerer, operand, id)?;
            volatile_copy(lowerer, [src, pointer], id, [MemFlagsData::new(), VOLATILE])
        }
        Repr::Memory(_) => Err(memory_access()),
    }
}

fn operand_address(lowerer: &mut Lowerer<'_>, operand: &Operand, id: LayoutId) -> Lowered<Value> {
    if let Operand::Copy(source) | Operand::Move(source) = operand {
        return place::expect_memory_place(lowerer, source);
    }
    let layout = lowerer.layout_of(id)?;
    let (size, align) = (layout.size, layout.align);
    let addr = temporary_memory_address(lowerer, size, align)?;
    memory::copy_operand_to_addr(lowerer, addr, operand, id)?;
    Ok(addr)
}

fn pair_layout(lowerer: &Lowerer<'_>, id: LayoutId) -> Lowered<((Type, Type), i32)> {
    let Repr::ScalarPair(first, second) = lowerer.layout_of(id)?.repr else {
        return Err(memory_access());
    };
    let types = (scalar_value_type(first)?, scalar_value_type(second)?);
    let offset = memory::pair_second_offset(types.0, types.1);
    Ok((types, i32::try_from(offset).map_err(|_| memory_access())?))
}

fn load_pair(lowerer: &mut Lowerer<'_>, pointer: Value, dest: &Place, id: LayoutId) -> Lowered<()> {
    let (types, offset) = pair_layout(lowerer, id)?;
    let first = lowerer.builder.ins().load(types.0, VOLATILE, pointer, 0);
    let second = lowerer
        .builder
        .ins()
        .load(types.1, VOLATILE, pointer, offset);
    memory::write_pair_place(lowerer, dest, (first, second), types)
}

fn store_pair(
    lowerer: &mut Lowerer<'_>,
    pointer: Value,
    operand: &Operand,
    id: LayoutId,
) -> Lowered<()> {
    let (types, offset) = pair_layout(lowerer, id)?;
    let (first, second) = memory::read_pair_operand(lowerer, operand, types)?;
    lowerer.builder.ins().store(VOLATILE, first, pointer, 0);
    lowerer
        .builder
        .ins()
        .store(VOLATILE, second, pointer, offset);
    Ok(())
}

fn volatile_copy(
    lowerer: &mut Lowerer<'_>,
    [src, dst]: [Value; 2],
    id: LayoutId,
    [load, store]: [MemFlagsData; 2],
) -> Lowered<()> {
    let layout = lowerer.layout_of(id)?;
    let size = usize::try_from(layout.size).map_err(|_| memory_access())?;
    let vector = matches!(layout.repr, Repr::Vector { .. });
    let mut cursor = 0;
    while cursor < size {
        let width = if vector && size - cursor >= 16 {
            16
        } else {
            bulk::chunk_width(size - cursor)
        };
        let ty = memory_chunk(width)?;
        let offset = i32::try_from(cursor).map_err(|_| memory_access())?;
        let value = lowerer.builder.ins().load(ty, load, src, offset);
        lowerer.builder.ins().store(store, value, dst, offset);
        cursor += width;
    }
    Ok(())
}

fn memory_chunk(width: usize) -> Lowered<Type> {
    match width {
        16 => Ok(types::I8X16),
        8 => Ok(types::I64),
        4 => Ok(types::I32),
        2 => Ok(types::I16),
        1 => Ok(types::I8),
        _ => Err(memory_access()),
    }
}
