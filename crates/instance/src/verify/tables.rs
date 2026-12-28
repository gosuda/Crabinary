//! Checks of the layout, constant, allocation and ABI tables.

use super::{Unresolved, VerifyError};
use crate::abi::{AbiRecord, AbiRecords};
use crate::body::{Body, BodyKind};
use crate::constant::{AllocId, ConstScalar, ConstValue, Constant, RelocTarget};
use crate::layout::{Fields, Layout, LayoutId, LayoutTable, Variants};

/// The byte count of a relocated address.
const WORD: u64 = 8;

pub(super) fn check(body: &Body, abis: &AbiRecords) -> Result<(), VerifyError> {
    let layouts = &body.layouts;
    layouts
        .0
        .iter()
        .try_for_each(|layout| layout_refs(layouts, layout))?;
    body.constants
        .iter()
        .try_for_each(|item| constant(body, item))?;
    allocations(body)?;
    abis.0.iter().try_for_each(|abi| record(layouts, abi))?;
    if let BodyKind::Static(data) = &body.kind {
        allocation(body, data.alloc)?;
    }
    Ok(())
}

pub(super) fn layout(layouts: &LayoutTable, id: LayoutId) -> Result<&Layout, VerifyError> {
    layouts.get(id).ok_or(VerifyError::Layout(id))
}

pub(super) fn all_layouts(
    layouts: &LayoutTable,
    ids: impl IntoIterator<Item = LayoutId>,
) -> Result<(), VerifyError> {
    ids.into_iter()
        .try_for_each(|id| layout(layouts, id).map(drop))
}

/// Every layout index inside one layout.
fn layout_refs(layouts: &LayoutTable, item: &Layout) -> Result<(), VerifyError> {
    all_layouts(layouts, item.pointee)?;
    field_refs(layouts, &item.fields)?;
    match &item.variants {
        Variants::Multiple { variants, .. } => {
            all_layouts(layouts, variants.iter().map(|variant| variant.layout))
        }
        Variants::Empty | Variants::Single { .. } => Ok(()),
    }
}

fn field_refs(layouts: &LayoutTable, fields: &Fields) -> Result<(), VerifyError> {
    match fields {
        Fields::Primitive => Ok(()),
        Fields::Union(members) => all_layouts(layouts, members.iter().copied()),
        Fields::Array { element, .. } => all_layouts(layouts, [*element]),
        Fields::Offsets(members) => all_layouts(layouts, members.iter().map(|field| field.layout)),
    }
}

fn constant(body: &Body, item: &Constant) -> Result<(), VerifyError> {
    layout(&body.layouts, item.layout)?;
    match &item.value {
        ConstValue::ZeroSized => Ok(()),
        ConstValue::Scalar(value) => scalar(body, value),
        ConstValue::Pair(first, second) => scalar(body, first).and_then(|()| scalar(body, second)),
        ConstValue::Indirect { alloc, .. } => allocation(body, *alloc),
        ConstValue::Unresolved { item } => Err(VerifyError::UnresolvedConstant(Unresolved::Item(
            item.clone(),
        ))),
    }
}

fn scalar(body: &Body, value: &ConstScalar) -> Result<(), VerifyError> {
    match value {
        ConstScalar::Int(_) => Ok(()),
        ConstScalar::Pointer { target, .. } => reloc_target(body, *target),
    }
}

fn reloc_target(body: &Body, target: RelocTarget) -> Result<(), VerifyError> {
    match target {
        RelocTarget::Alloc(id) => allocation(body, id),
        RelocTarget::Symbol(id) => body
            .symbol_ref(id)
            .map(drop)
            .ok_or(VerifyError::UnresolvedConstant(Unresolved::Symbol(id))),
    }
}

fn allocation(body: &Body, id: AllocId) -> Result<(), VerifyError> {
    body.allocation(id)
        .map(drop)
        .ok_or(VerifyError::UnresolvedConstant(Unresolved::Allocation(id)))
}

fn allocations(body: &Body) -> Result<(), VerifyError> {
    for (index, memory) in (0..).zip(&body.allocations) {
        let length = u64::try_from(memory.bytes.len()).unwrap_or(u64::MAX);
        for relocation in &memory.relocations {
            reloc_target(body, relocation.target)?;
            word_fits(relocation.offset, length, AllocId(index))?;
        }
    }
    Ok(())
}

/// The 8 bytes at `offset` lie inside `length` bytes.
fn word_fits(offset: u64, length: u64, id: AllocId) -> Result<(), VerifyError> {
    offset
        .checked_add(WORD)
        .filter(|end| *end <= length)
        .map(drop)
        .ok_or(VerifyError::Relocation(id))
}

fn record(layouts: &LayoutTable, abi: &AbiRecord) -> Result<(), VerifyError> {
    all_layouts(layouts, abi.args.iter().map(|arg| arg.layout))?;
    layout(layouts, abi.ret.layout)?;
    let fixed = usize::try_from(abi.fixed_count).unwrap_or(usize::MAX);
    let count = abi.args.len();
    let fits = if abi.variadic {
        fixed <= count && abi.promoted.len() == count - fixed
    } else {
        fixed == count && abi.promoted.is_empty()
    };
    if fits {
        Ok(())
    } else {
        Err(VerifyError::ArgumentCount {
            expected: fixed,
            found: count,
        })
    }
}
