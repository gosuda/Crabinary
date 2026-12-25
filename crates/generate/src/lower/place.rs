//! Place resolution and projection byte-offset calculation.

use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use cranelift_frontend::Variable;
use instance::layout::{Fields, Layout, LayoutId, Repr, Tail};
use instance::mir::{LocalId, Place, Projection, ProjectionKind};

use super::locals::is_wide_pointer;
use super::value::to_i64;
use super::{LocalStorage, Lowered, Lowerer, scalar_type, unsupported};

/// Where a resolved MIR place lives.
#[derive(Clone, Copy)]
pub(super) enum PlaceRef {
    ZeroSized,
    Var(Variable),
    Memory(Value),
}

/// The runtime base address, optional unsized metadata and current layout of a place walk.
#[derive(Clone, Copy)]
pub(super) struct AddrState {
    pub addr: Value,
    pub meta: Option<Value>,
    pub layout: LayoutId,
}

impl AddrState {
    const fn at(addr: Value, layout: LayoutId) -> Self {
        Self {
            addr,
            meta: None,
            layout,
        }
    }

    const fn with_meta(addr: Value, meta: Option<Value>, layout: LayoutId) -> Self {
        Self {
            addr,
            meta,
            layout,
        }
    }
}

#[derive(Clone, Copy)]
struct SubsliceSpec {
    from: u64,
    to: u64,
    from_end: bool,
}

/// Resolves a place to its zero-sized marker, SSA variable or runtime memory address.
pub(super) fn resolve_place(lowerer: &mut Lowerer<'_>, place: &Place) -> Lowered<PlaceRef> {
    let final_id = lowerer.place_layout(place)?;
    if lowerer.layout_of(final_id)?.size == 0 {
        return Ok(PlaceRef::ZeroSized);
    }
    if place.projection.is_empty() {
        return resolve_local_place(lowerer, place.local);
    }
    let state = place_addr_state(lowerer, place)?;
    Ok(PlaceRef::Memory(state.addr))
}

fn resolve_local_place(lowerer: &mut Lowerer<'_>, local: LocalId) -> Lowered<PlaceRef> {
    match local_storage(lowerer, local)? {
        LocalStorage::ZeroSized => Ok(PlaceRef::ZeroSized),
        LocalStorage::Var(var) => Ok(PlaceRef::Var(var)),
        LocalStorage::Slot(slot) => Ok(PlaceRef::Memory(lowerer.stack_slot_addr(slot))),
    }
}

/// Resolves a non-ZST memory place to its base address.
pub(super) fn expect_memory_place(lowerer: &mut Lowerer<'_>, place: &Place) -> Lowered<Value> {
    match resolve_place(lowerer, place)? {
        PlaceRef::Memory(addr) => Ok(addr),
        PlaceRef::ZeroSized | PlaceRef::Var(_) => Err(unsupported()),
    }
}

/// Reads a scalar value from any MIR place.
pub(super) fn read_scalar_place(lowerer: &mut Lowerer<'_>, place: &Place) -> Lowered<Value> {
    let id = lowerer.place_layout(place)?;
    let ty = lowerer.layout_type(id)?;
    match resolve_place(lowerer, place)? {
        PlaceRef::Var(var) => lowerer.builder.try_use_var(var).map_err(|_| unsupported()),
        PlaceRef::Memory(addr) => Ok(lowerer.load_mem(ty, addr, 0)),
        PlaceRef::ZeroSized => Err(unsupported()),
    }
}

/// Writes a scalar value to any MIR place.
pub(super) fn write_scalar_place(
    lowerer: &mut Lowerer<'_>,
    place: &Place,
    value: Value,
) -> Lowered<()> {
    let id = lowerer.place_layout(place)?;
    let ty = lowerer.layout_type(id)?;
    if lowerer.type_of(value) != ty {
        return Err(unsupported());
    }
    match resolve_place(lowerer, place)? {
        PlaceRef::Var(var) => lowerer
            .builder
            .try_def_var(var, value)
            .map_err(|_| unsupported()),
        PlaceRef::Memory(addr) => {
            lowerer.store_mem(value, addr, 0);
            Ok(())
        }
        PlaceRef::ZeroSized => Ok(()),
    }
}

/// Walks all projections of `place`, yielding its runtime address and optional slice metadata.
pub(super) fn place_addr_state(lowerer: &mut Lowerer<'_>, place: &Place) -> Lowered<AddrState> {
    let local_id = lowerer.code.local(place.local).ok_or_else(unsupported)?;
    if let [first, rest @ ..] = place.projection.as_slice()
        && first.kind == ProjectionKind::Deref
    {
        let initial = deref_local(lowerer, place.local, local_id, first.layout)?;
        return fold_projections(lowerer, initial, rest);
    }
    let LocalStorage::Slot(slot) = local_storage(lowerer, place.local)? else {
        return Err(unsupported());
    };
    let initial = AddrState::at(lowerer.stack_slot_addr(slot), local_id);
    fold_projections(lowerer, initial, &place.projection)
}

fn local_storage(lowerer: &Lowerer<'_>, local: LocalId) -> Lowered<LocalStorage> {
    let index = usize::try_from(local.0).map_err(|_| unsupported())?;
    lowerer.locals.get(index).copied().ok_or_else(unsupported)
}

fn read_local_scalar(lowerer: &mut Lowerer<'_>, local: LocalId, expected: Type) -> Lowered<Value> {
    let value = match local_storage(lowerer, local)? {
        LocalStorage::Var(var) => lowerer.builder.try_use_var(var).map_err(|_| unsupported())?,
        LocalStorage::Slot(slot) => {
            let addr = lowerer.stack_slot_addr(slot);
            lowerer.load_mem(expected, addr, 0)
        }
        LocalStorage::ZeroSized => return Err(unsupported()),
    };
    if lowerer.type_of(value) != expected {
        return Err(unsupported());
    }
    Ok(value)
}

fn deref_local(
    lowerer: &mut Lowerer<'_>,
    local: LocalId,
    ptr_id: LayoutId,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let ptr_layout = lowerer.layout_of(ptr_id)?;
    if scalar_type(ptr_layout)? == Some(types::I64) {
        let addr = read_local_scalar(lowerer, local, types::I64)?;
        return Ok(AddrState::at(addr, target_id));
    }
    if is_wide_pointer(ptr_layout)? {
        return deref_wide_local(lowerer, local, target_id);
    }
    Err(unsupported())
}

fn deref_wide_local(
    lowerer: &mut Lowerer<'_>,
    local: LocalId,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let LocalStorage::Slot(slot) = local_storage(lowerer, local)? else {
        return Err(unsupported());
    };
    let slot_addr = lowerer.stack_slot_addr(slot);
    let addr = lowerer.load_mem(types::I64, slot_addr, 0);
    let meta = lowerer.load_mem(types::I64, slot_addr, 8);
    Ok(AddrState::with_meta(addr, Some(meta), target_id))
}

fn fold_projections(
    lowerer: &mut Lowerer<'_>,
    mut state: AddrState,
    steps: &[Projection],
) -> Lowered<AddrState> {
    for step in steps {
        state = project_step(lowerer, state, *step)?;
    }
    Ok(state)
}

fn project_step(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    step: Projection,
) -> Lowered<AddrState> {
    match step.kind {
        ProjectionKind::Deref => project_deref(lowerer, state, step.layout),
        ProjectionKind::Field(index) => project_field(lowerer, state, index, step.layout),
        ProjectionKind::Downcast(_) => Ok(AddrState::at(state.addr, step.layout)),
        ProjectionKind::Index(local) => project_index(lowerer, state, local, step.layout),
        ProjectionKind::ConstantIndex { offset, from_end } => {
            project_const_index(lowerer, state, offset, from_end, step.layout)
        }
        ProjectionKind::Subslice { from, to, from_end } => {
            let spec = SubsliceSpec {
                from,
                to,
                from_end,
            };
            project_subslice(lowerer, state, spec, step.layout)
        }
    }
}

fn project_deref(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let base = lowerer.layout_of(state.layout)?;
    if scalar_type(base)? == Some(types::I64) {
        let addr = lowerer.load_mem(types::I64, state.addr, 0);
        return Ok(AddrState::at(addr, target_id));
    }
    if is_wide_pointer(base)? {
        let addr = lowerer.load_mem(types::I64, state.addr, 0);
        let meta = lowerer.load_mem(types::I64, state.addr, 8);
        return Ok(AddrState::with_meta(addr, Some(meta), target_id));
    }
    Err(unsupported())
}

fn field_offset(fields: &Fields, index: u32) -> Lowered<u64> {
    let idx = usize::try_from(index).map_err(|_| unsupported())?;
    match fields {
        Fields::Offsets(members) => {
            let member = members.get(idx).ok_or_else(unsupported)?;
            Ok(member.offset)
        }
        Fields::Union(members) if idx < members.len() => Ok(0),
        Fields::Primitive | Fields::Union(_) | Fields::Array { .. } => Err(unsupported()),
    }
}

fn project_field(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    index: u32,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let base = lowerer.layout_of(state.layout)?;
    let offset = field_offset(&base.fields, index)?;
    let addr = add_const_offset(lowerer, state.addr, offset)?;
    let next = lowerer.layout_of(target_id)?;
    let unsized_tail = matches!(next.repr, Repr::Memory(Tail::Slice | Tail::TraitObject));
    let meta = if unsized_tail { state.meta } else { None };
    Ok(AddrState::with_meta(addr, meta, target_id))
}

fn project_index(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    local: LocalId,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let base = lowerer.layout_of(state.layout)?;
    let Fields::Array { stride, .. } = base.fields else {
        return Err(unsupported());
    };
    let index = read_local_scalar(lowerer, local, types::I64)?;
    let addr = add_scaled_offset(lowerer, state.addr, index, stride)?;
    Ok(AddrState::at(addr, target_id))
}

fn add_indexed_const_offset(
    lowerer: &mut Lowerer<'_>,
    addr: Value,
    index: u64,
    stride: u64,
) -> Lowered<Value> {
    let bytes = index.checked_mul(stride).ok_or_else(unsupported)?;
    add_const_offset(lowerer, addr, bytes)
}

fn project_const_index(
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
    const_index_from_end(lowerer, state, (stride, count), offset, is_slice, target_id)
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
        let delta = iconst_u64(lowerer, offset)?;
        let index = lowerer.builder.ins().isub(len, delta);
        let addr = add_scaled_offset(lowerer, state.addr, index, stride)?;
        return Ok(AddrState::at(addr, target_id));
    }
    let index = count.checked_sub(offset).ok_or_else(unsupported)?;
    let addr = add_indexed_const_offset(lowerer, state.addr, index, stride)?;
    Ok(AddrState::at(addr, target_id))
}

fn project_subslice(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    spec: SubsliceSpec,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let base = lowerer.layout_of(state.layout)?;
    let Fields::Array { stride, count, .. } = base.fields else {
        return Err(unsupported());
    };
    let addr = add_indexed_const_offset(lowerer, state.addr, spec.from, stride)?;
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
        let len = spec.to.checked_sub(spec.from).ok_or_else(unsupported)?;
        return iconst_u64(lowerer, len);
    }
    let trimmed = spec.from.checked_add(spec.to).ok_or_else(unsupported)?;
    if base.repr == Repr::Memory(Tail::Slice) {
        let old_len = meta.ok_or_else(unsupported)?;
        let delta = iconst_u64(lowerer, trimmed)?;
        return Ok(lowerer.builder.ins().isub(old_len, delta));
    }
    let len = count.checked_sub(trimmed).ok_or_else(unsupported)?;
    iconst_u64(lowerer, len)
}

/// Emits `iconst(types::I64, value)` for a 64-bit unsigned integer.
pub(super) fn iconst_u64(lowerer: &mut Lowerer<'_>, value: u64) -> Lowered<Value> {
    let imm = to_i64(u128::from(value))?;
    Ok(lowerer.builder.ins().iconst(types::I64, imm))
}

/// Adds a constant byte offset to a 64-bit pointer value.
pub(super) fn add_const_offset(
    lowerer: &mut Lowerer<'_>,
    addr: Value,
    offset: u64,
) -> Lowered<Value> {
    if offset == 0 {
        return Ok(addr);
    }
    let delta = iconst_u64(lowerer, offset)?;
    Ok(lowerer.builder.ins().iadd(addr, delta))
}

/// Adds `index * stride` bytes to a 64-bit pointer value.
pub(super) fn add_scaled_offset(
    lowerer: &mut Lowerer<'_>,
    addr: Value,
    index: Value,
    stride: u64,
) -> Lowered<Value> {
    if stride == 0 {
        return Ok(addr);
    }
    let delta = if stride == 1 {
        index
    } else {
        let scale = iconst_u64(lowerer, stride)?;
        lowerer.builder.ins().imul(index, scale)
    };
    Ok(lowerer.builder.ins().iadd(addr, delta))
}
