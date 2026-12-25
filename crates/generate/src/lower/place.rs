//! Local storage selection and place projection addressing.

use cranelift_codegen::ir::{InstBuilder, MemFlags, Value, types};
use cranelift_frontend::Variable;
use instance::body::{Body, Code};
use instance::layout::{Fields, Layout, LayoutId, Repr, Scalar, Tail, Variants};
use instance::mir::{
    Block, LocalId, Operand, Place, Projection, ProjectionKind, Rvalue, StatementKind,
};
use instance::terminator::{Callee, TerminatorKind};

use super::value::to_i64;
use super::{LocalStorage, Lowered, Lowerer, scalar_type, scalar_value_type, unsupported};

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

/// Whether `layout` is a 16-byte wide pointer `(data_ptr, metadata)`.
pub(super) fn is_wide_pointer(layout: &Layout) -> Lowered<bool> {
    if layout.pointee.is_none() || layout.size != 16 {
        return Ok(false);
    }
    let Repr::ScalarPair(Scalar::Pointer, second) = layout.repr else {
        return Ok(false);
    };
    Ok(scalar_value_type(second)? == types::I64)
}

/// Marks each local that requires an explicit Cranelift stack slot.
pub(super) fn stack_locals(body: &Body, code: &Code) -> Lowered<Vec<bool>> {
    let mut flags = Vec::with_capacity(code.locals.len());
    for id in &code.locals {
        let layout = body.layouts.get(*id).ok_or_else(unsupported)?;
        flags.push(layout_needs_slot(layout));
    }
    for block in &code.blocks {
        mark_block_places(block, &mut flags)?;
    }
    Ok(flags)
}

fn layout_needs_slot(layout: &Layout) -> bool {
    if layout.size == 0 {
        return false;
    }
    let non_primitive_fields = !matches!(layout.fields, Fields::Primitive);
    let non_trivial_variants = !matches!(
        layout.variants,
        Variants::Single {
            index: 0,
            discriminant: 0,
        }
    );
    let compound_repr = matches!(
        layout.repr,
        Repr::Memory(Tail::Sized) | Repr::ScalarPair(_, _)
    );
    compound_repr || non_primitive_fields || non_trivial_variants
}

fn mark_local(flags: &mut [bool], local: LocalId) -> Lowered<()> {
    let index = usize::try_from(local.0).map_err(|_| unsupported())?;
    let slot = flags.get_mut(index).ok_or_else(unsupported)?;
    *slot = true;
    Ok(())
}

fn starts_with_deref(place: &Place) -> bool {
    place
        .projection
        .first()
        .is_some_and(|step| step.kind == ProjectionKind::Deref)
}

fn mark_place(place: &Place, force_base: bool, flags: &mut [bool]) -> Lowered<()> {
    if !starts_with_deref(place) && (force_base || !place.projection.is_empty()) {
        mark_local(flags, place.local)?;
    }
    Ok(())
}

fn mark_operand(operand: &Operand, flags: &mut [bool]) -> Lowered<()> {
    if let Operand::Copy(place) | Operand::Move(place) = operand {
        mark_place(place, false, flags)?;
    }
    Ok(())
}

fn mark_rvalue(value: &Rvalue, flags: &mut [bool]) -> Lowered<()> {
    match value {
        Rvalue::Use(op) | Rvalue::Repeat { value: op, .. } => mark_operand(op, flags),
        Rvalue::Cast { operand, .. } | Rvalue::Unary { operand, .. } => {
            mark_operand(operand, flags)
        }
        Rvalue::Binary { left, right, .. } => {
            mark_operand(left, flags)?;
            mark_operand(right, flags)
        }
        Rvalue::AddressOf(place) | Rvalue::Discriminant(place) => mark_place(place, true, flags),
        Rvalue::Aggregate { fields, .. } => {
            for field in fields {
                mark_operand(field, flags)?;
            }
            Ok(())
        }
        Rvalue::ThreadLocalAddress(_) => Ok(()),
    }
}

fn mark_block_places(block: &Block, flags: &mut [bool]) -> Lowered<()> {
    for statement in &block.statements {
        mark_statement_places(&statement.kind, flags)?;
    }
    mark_terminator_places(&block.terminator.kind, flags)
}

fn mark_statement_places(kind: &StatementKind, flags: &mut [bool]) -> Lowered<()> {
    match kind {
        StatementKind::Assign { place, value } => {
            mark_place(place, false, flags)?;
            mark_rvalue(value, flags)
        }
        StatementKind::SetDiscriminant { place, .. } => mark_place(place, true, flags),
        StatementKind::Assume(op) => mark_operand(op, flags),
        StatementKind::CopyNonOverlapping {
            source,
            destination,
            count,
        } => {
            mark_operand(source, flags)?;
            mark_operand(destination, flags)?;
            mark_operand(count, flags)
        }
    }
}

fn mark_terminator_places(kind: &TerminatorKind, flags: &mut [bool]) -> Lowered<()> {
    match kind {
        TerminatorKind::Switch { value, .. } => mark_operand(value, flags),
        TerminatorKind::Call {
            callee,
            args,
            destination,
            ..
        } => {
            if let Callee::Indirect { pointer, .. } = callee {
                mark_operand(pointer, flags)?;
            }
            for arg in args {
                mark_operand(arg, flags)?;
            }
            mark_place(destination, false, flags)
        }
        TerminatorKind::Goto(_)
        | TerminatorKind::Return
        | TerminatorKind::Unreachable
        | TerminatorKind::Resume
        | TerminatorKind::Abort(_) => Ok(()),
    }
}

/// Resolves a place to its zero-sized marker, SSA variable or runtime memory address.
pub(super) fn resolve_place(lowerer: &mut Lowerer<'_>, place: &Place) -> Lowered<PlaceRef> {
    let final_id = lowerer.code.place_layout(place).ok_or_else(unsupported)?;
    let final_layout = lowerer.layout_of(final_id)?;
    if final_layout.size == 0 {
        return Ok(PlaceRef::ZeroSized);
    }
    if place.projection.is_empty() {
        return match local_storage(lowerer, place.local)? {
            LocalStorage::ZeroSized => Ok(PlaceRef::ZeroSized),
            LocalStorage::Var(var) => Ok(PlaceRef::Var(var)),
            LocalStorage::Slot(slot) => {
                let addr = lowerer.builder.ins().stack_addr(types::I64, slot, 0);
                Ok(PlaceRef::Memory(addr))
            }
        };
    }
    let state = place_addr_state(lowerer, place)?;
    Ok(PlaceRef::Memory(state.addr))
}

/// Resolves a non-ZST memory place to its base address.
pub(super) fn expect_memory_place(lowerer: &mut Lowerer<'_>, place: &Place) -> Lowered<Value> {
    match resolve_place(lowerer, place)? {
        PlaceRef::Memory(addr) => Ok(addr),
        PlaceRef::ZeroSized | PlaceRef::Var(_) => Err(unsupported()),
    }
}

/// Reads a scalar value from any MIR place (SSA variable, stack slot or projected address).
pub(super) fn read_scalar_place(lowerer: &mut Lowerer<'_>, place: &Place) -> Lowered<Value> {
    let id = lowerer.code.place_layout(place).ok_or_else(unsupported)?;
    let ty = lowerer.layout_type(id)?;
    match resolve_place(lowerer, place)? {
        PlaceRef::Var(var) => lowerer.builder.try_use_var(var).map_err(|_| unsupported()),
        PlaceRef::Memory(addr) => Ok(lowerer.builder.ins().load(ty, MemFlags::new(), addr, 0)),
        PlaceRef::ZeroSized => Err(unsupported()),
    }
}

/// Writes a scalar value to any MIR place (SSA variable, stack slot or projected address).
pub(super) fn write_scalar_place(
    lowerer: &mut Lowerer<'_>,
    place: &Place,
    value: Value,
) -> Lowered<()> {
    let id = lowerer.code.place_layout(place).ok_or_else(unsupported)?;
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
            lowerer.builder.ins().store(MemFlags::new(), value, addr, 0);
            Ok(())
        }
        PlaceRef::ZeroSized => Ok(()),
    }
}

/// Walks all projections of `place`, yielding its runtime address and optional slice/trait metadata.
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
    let addr = lowerer.builder.ins().stack_addr(types::I64, slot, 0);
    let initial = AddrState {
        addr,
        meta: None,
        layout: local_id,
    };
    fold_projections(lowerer, initial, &place.projection)
}

fn local_storage(lowerer: &Lowerer<'_>, local: LocalId) -> Lowered<LocalStorage> {
    let index = usize::try_from(local.0).map_err(|_| unsupported())?;
    lowerer.locals.get(index).copied().ok_or_else(unsupported)
}

fn read_local_scalar(
    lowerer: &mut Lowerer<'_>,
    local: LocalId,
    expected: cranelift_codegen::ir::Type,
) -> Lowered<Value> {
    let value = match local_storage(lowerer, local)? {
        LocalStorage::Var(var) => lowerer.builder.try_use_var(var).map_err(|_| unsupported())?,
        LocalStorage::Slot(slot) => {
            let addr = lowerer.builder.ins().stack_addr(types::I64, slot, 0);
            lowerer
                .builder
                .ins()
                .load(expected, MemFlags::new(), addr, 0)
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
        return Ok(AddrState {
            addr,
            meta: None,
            layout: target_id,
        });
    }
    if is_wide_pointer(ptr_layout)? {
        let LocalStorage::Slot(slot) = local_storage(lowerer, local)? else {
            return Err(unsupported());
        };
        let slot_addr = lowerer.builder.ins().stack_addr(types::I64, slot, 0);
        let addr = lowerer
            .builder
            .ins()
            .load(types::I64, MemFlags::new(), slot_addr, 0);
        let meta = lowerer
            .builder
            .ins()
            .load(types::I64, MemFlags::new(), slot_addr, 8);
        return Ok(AddrState {
            addr,
            meta: Some(meta),
            layout: target_id,
        });
    }
    Err(unsupported())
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
        ProjectionKind::Downcast(_) => Ok(AddrState {
            addr: state.addr,
            meta: None,
            layout: step.layout,
        }),
        ProjectionKind::Index(local) => project_index(lowerer, state, local, step.layout),
        ProjectionKind::ConstantIndex { offset, from_end } => {
            project_const_index(lowerer, state, offset, from_end, step.layout)
        }
        ProjectionKind::Subslice { from, to, from_end } => {
            project_subslice(lowerer, state, from, to, from_end, step.layout)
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
        let addr = lowerer
            .builder
            .ins()
            .load(types::I64, MemFlags::new(), state.addr, 0);
        return Ok(AddrState {
            addr,
            meta: None,
            layout: target_id,
        });
    }
    if is_wide_pointer(base)? {
        let addr = lowerer
            .builder
            .ins()
            .load(types::I64, MemFlags::new(), state.addr, 0);
        let meta = lowerer
            .builder
            .ins()
            .load(types::I64, MemFlags::new(), state.addr, 8);
        return Ok(AddrState {
            addr,
            meta: Some(meta),
            layout: target_id,
        });
    }
    Err(unsupported())
}

fn field_offset(fields: &Fields, index: u32) -> Lowered<u64> {
    let idx = usize::try_from(index).map_err(|_| unsupported())?;
    match fields {
        Fields::Offsets(members) => members
            .get(idx)
            .map(|field| field.offset)
            .ok_or_else(unsupported),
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
    Ok(AddrState {
        addr,
        meta,
        layout: target_id,
    })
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
    Ok(AddrState {
        addr,
        meta: None,
        layout: target_id,
    })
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
        let bytes = offset.checked_mul(stride).ok_or_else(unsupported)?;
        let addr = add_const_offset(lowerer, state.addr, bytes)?;
        return Ok(AddrState {
            addr,
            meta: None,
            layout: target_id,
        });
    }
    if base.repr == Repr::Memory(Tail::Slice) {
        let len = state.meta.ok_or_else(unsupported)?;
        let delta = iconst_u64(lowerer, offset)?;
        let index = lowerer.builder.ins().isub(len, delta);
        let addr = add_scaled_offset(lowerer, state.addr, index, stride)?;
        return Ok(AddrState {
            addr,
            meta: None,
            layout: target_id,
        });
    }
    let index = count.checked_sub(offset).ok_or_else(unsupported)?;
    let bytes = index.checked_mul(stride).ok_or_else(unsupported)?;
    let addr = add_const_offset(lowerer, state.addr, bytes)?;
    Ok(AddrState {
        addr,
        meta: None,
        layout: target_id,
    })
}

fn project_subslice(
    lowerer: &mut Lowerer<'_>,
    state: AddrState,
    from: u64,
    to: u64,
    from_end: bool,
    target_id: LayoutId,
) -> Lowered<AddrState> {
    let base = lowerer.layout_of(state.layout)?;
    let Fields::Array { stride, count, .. } = base.fields else {
        return Err(unsupported());
    };
    let start_bytes = from.checked_mul(stride).ok_or_else(unsupported)?;
    let addr = add_const_offset(lowerer, state.addr, start_bytes)?;
    let next = lowerer.layout_of(target_id)?;
    if next.repr != Repr::Memory(Tail::Slice) {
        return Ok(AddrState {
            addr,
            meta: None,
            layout: target_id,
        });
    }
    let meta = subslice_len(lowerer, base, state.meta, from, to, from_end, count)?;
    Ok(AddrState {
        addr,
        meta: Some(meta),
        layout: target_id,
    })
}

fn subslice_len(
    lowerer: &mut Lowerer<'_>,
    base: &Layout,
    meta: Option<Value>,
    from: u64,
    to: u64,
    from_end: bool,
    count: u64,
) -> Lowered<Value> {
    if !from_end {
        let len = to.checked_sub(from).ok_or_else(unsupported)?;
        return iconst_u64(lowerer, len);
    }
    let trimmed = from.checked_add(to).ok_or_else(unsupported)?;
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
