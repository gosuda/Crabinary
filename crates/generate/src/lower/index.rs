//! Array and slice index, constant-index and subslice place projections.

use cranelift_codegen::ir::{InstBuilder, Value, types};
use instance::layout::{Fields, Layout, LayoutId, Repr, Tail};
use instance::mir::LocalId;

use super::place::AddrState;
use super::{Lowered, Lowerer, place, unsupported};

#[derive(Clone, Copy)]
pub(super) struct SubsliceSpec {
    pub start: u64,
    pub end: u64,
    pub from_end: bool,
}

pub(super) fn project_index(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    local: LocalId,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let base = lowerer.layout_of(state.layout)?;
    let Fields::Array { stride, .. } = base.fields else {
        return Err(unsupported());
    };
    let index = place::read_local_scalar(lowerer, local, types::I64)?;
    let addr = place::add_scaled_offset(lowerer, state.addr, index, stride)?;
    Ok(AddrState::at(addr, target_id))
}

fn add_indexed_const_offset(
    lowerer: &mut Lowerer<'_>,
    addr: Value,
    index: u64,
    stride: u64,
) -> Lowered<Value> {
    let bytes = index.checked_mul(stride).ok_or_else(unsupported)?;
    place::add_const_offset(lowerer, addr, bytes)
}

pub(super) fn project_const_index(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    offset: u64,
    from_end: bool,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let base = lowerer.layout_of(state.layout)?;
    let Fields::Array { stride, count, .. } = base.fields else {
        return Err(unsupported());
    };
    if !from_end {
        let addr = add_indexed_const_offset(lowerer, state.addr, offset, stride)?;
        return Ok(AddrState::at(addr, target_id));
    }
    let is_slice = base.repr == Repr::Memory(Tail::Slice);
    let shape = (stride, count);
    const_index_from_end(lowerer, state, shape, offset, is_slice, target_id)
}

fn const_index_from_end(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    array: (u64, u64),
    offset: u64,
    is_slice: bool,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let (stride, count) = array;
    if is_slice {
        let len = state.meta.ok_or_else(unsupported)?;
        let delta = place::iconst_u64(lowerer, offset)?;
        let index = lowerer.builder.ins().isub(len, delta);
        let addr = place::add_scaled_offset(lowerer, state.addr, index, stride)?;
        return Ok(AddrState::at(addr, target_id));
    }
    let index = count.checked_sub(offset).ok_or_else(unsupported)?;
    let addr = add_indexed_const_offset(lowerer, state.addr, index, stride)?;
    Ok(AddrState::at(addr, target_id))
}

pub(super) fn project_subslice(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    spec: SubsliceSpec,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let base = lowerer.layout_of(state.layout)?;
    let Fields::Array { stride, count, .. } = base.fields else {
        return Err(unsupported());
    };
    let addr = add_indexed_const_offset(lowerer, state.addr, spec.start, stride)?;
    let next = lowerer.layout_of(target_id)?;
    if next.repr != Repr::Memory(Tail::Slice) {
        return Ok(AddrState::at(addr, target_id));
    }
    let base_owned = base.clone();
    let meta = subslice_len(lowerer, &base_owned, state.meta, spec, count)?;
    Ok(AddrState::with_meta(addr, Some(meta), target_id))
}

fn subslice_len(
    lowerer: &mut Lowerer<'_>,
    base: &Layout,
    meta: Option<Value>,
    spec: SubsliceSpec,
    count: u64,
) -> Lowered<Value> {
    if !spec.from_end {
        let len = spec.end.checked_sub(spec.start).ok_or_else(unsupported)?;
        return place::iconst_u64(lowerer, len);
    }
    let trimmed = spec.start.checked_add(spec.end).ok_or_else(unsupported)?;
    if base.repr == Repr::Memory(Tail::Slice) {
        let old_len = meta.ok_or_else(unsupported)?;
        let delta = place::iconst_u64(lowerer, trimmed)?;
        return Ok(lowerer.builder.ins().isub(old_len, delta));
    }
    let len = count.checked_sub(trimmed).ok_or_else(unsupported)?;
    place::iconst_u64(lowerer, len)
}
