//! Place projections to addresses.

use cranelift_codegen::ir::{InstBuilder, Value, types};
use instance::layout::{Fields, Layout, LayoutId, Repr, Tail};
use instance::mir::{LocalId, Operand, Place, Projection, ProjectionKind};

use super::memory::Val;
use super::{Local, Lowered, Lowerer, ensure, unsupported};

/// A place in memory, with the metadata of an unsized place.
#[derive(Clone, Copy)]
pub(super) struct Cursor {
    pub(super) addr: Value,
    pub(super) meta: Option<Value>,
    pub(super) layout: LayoutId,
}

/// Where a place lives: a whole SSA local, or memory.
#[derive(Clone, Copy)]
pub(super) enum PlaceRef {
    Local(usize),
    Memory(Cursor),
}

/// The offset of one field.
pub(super) fn field_offset(fields: &Fields, index: u64) -> Lowered<u64> {
    let position = usize::try_from(index).map_err(|_| unsupported())?;
    match fields {
        Fields::Offsets(list) => list
            .get(position)
            .map(|field| field.offset)
            .ok_or_else(unsupported),
        Fields::Union(_) => Ok(0),
        Fields::Array { stride, .. } => stride.checked_mul(index).ok_or_else(unsupported),
        Fields::Primitive => Err(unsupported()),
    }
}

fn is_slice(layout: &Layout) -> bool {
    matches!(layout.repr, Repr::Memory(Tail::Slice))
}

impl Lowerer<'_> {
    pub(super) fn place(&mut self, place: &Place) -> Lowered<PlaceRef> {
        let index = usize::try_from(place.local.0).map_err(|_| unsupported())?;
        let local = *self.locals.get(index).ok_or_else(unsupported)?;
        let (cursor, rest) = match (local, place.projection.split_first()) {
            (Local::Memory(addr), _) => {
                let layout = self.local_layout(index)?;
                let cursor = Cursor {
                    addr,
                    meta: None,
                    layout,
                };
                (cursor, place.projection.as_slice())
            }
            (_, None) => return Ok(PlaceRef::Local(index)),
            (_, Some((first, rest))) if first.kind == ProjectionKind::Deref => {
                let value = self.read_local(index)?;
                (deref_value(value, first.layout)?, rest)
            }
            _ => return Err(unsupported()),
        };
        rest.iter()
            .try_fold(cursor, |cursor, step| self.project(cursor, *step))
            .map(PlaceRef::Memory)
    }

    fn project(&mut self, cursor: Cursor, step: Projection) -> Lowered<Cursor> {
        match step.kind {
            ProjectionKind::Deref => {
                let value = self.load(cursor.addr, cursor.layout)?;
                deref_value(value, step.layout)
            }
            ProjectionKind::Field(index) => self.field(cursor, index, step.layout),
            ProjectionKind::Index(local) => self.index(cursor, local, step.layout),
            ProjectionKind::ConstantIndex { offset, from_end } => {
                self.constant_index(cursor, (offset, from_end), step.layout)
            }
            ProjectionKind::Subslice { from, to, from_end } => {
                self.subslice(cursor, (from, to, from_end), step.layout)
            }
            ProjectionKind::Downcast(_) => Ok(Cursor {
                layout: step.layout,
                ..cursor
            }),
        }
    }

    fn field(&mut self, cursor: Cursor, index: u32, layout: LayoutId) -> Lowered<Cursor> {
        let offset = field_offset(&self.layout(cursor.layout)?.fields, u64::from(index))?;
        let meta = match self.layout(layout)?.repr {
            Repr::Memory(Tail::Slice) => cursor.meta,
            Repr::Memory(Tail::TraitObject) => return Err(unsupported()),
            _ if self.slice_tailed(layout, &mut Vec::new())? => cursor.meta,
            _ => None,
        };
        Ok(Cursor {
            addr: self.add_offset(cursor.addr, offset),
            meta,
            layout,
        })
    }

    /// Whether `layout` is, or ends in, a slice.
    fn slice_tailed(&self, layout: LayoutId, seen: &mut Vec<LayoutId>) -> Lowered<bool> {
        if seen.contains(&layout) {
            return Ok(false);
        }
        seen.push(layout);
        let current = self.layout(layout)?;
        if is_slice(current) {
            return Ok(true);
        }
        let fields: Vec<LayoutId> = match &current.fields {
            Fields::Offsets(fields) => fields.iter().map(|field| field.layout).collect(),
            _ => return Ok(false),
        };
        self.any_slice_tailed(&fields, seen)
    }

    fn any_slice_tailed(&self, fields: &[LayoutId], seen: &mut Vec<LayoutId>) -> Lowered<bool> {
        fields.iter().try_fold(false, |found, field| {
            Ok(found || self.slice_tailed(*field, seen)?)
        })
    }

    fn stride(&self, layout: LayoutId) -> Lowered<u64> {
        match self.layout(layout)?.fields {
            Fields::Array { stride, .. } => Ok(stride),
            _ => Err(unsupported()),
        }
    }

    fn element(&mut self, cursor: Cursor, index: Value, layout: LayoutId) -> Lowered<Cursor> {
        let stride = self.stride(cursor.layout)?;
        let stride = self.iconst(types::I64, stride);
        let offset = self.builder.ins().imul(index, stride);
        Ok(Cursor {
            addr: self.builder.ins().iadd(cursor.addr, offset),
            meta: None,
            layout,
        })
    }

    fn index(&mut self, cursor: Cursor, local: LocalId, layout: LayoutId) -> Lowered<Cursor> {
        let index = Place {
            local,
            projection: Vec::new(),
        };
        let index = self.value(&Operand::Copy(index))?;
        ensure(self.builder.func.dfg.value_type(index) == types::I64)?;
        self.element(cursor, index, layout)
    }

    /// The element count of an array or slice cursor.
    fn length(&mut self, cursor: Cursor) -> Lowered<Value> {
        let layout = self.layout(cursor.layout)?;
        if is_slice(layout) {
            return cursor.meta.ok_or_else(unsupported);
        }
        match layout.fields {
            Fields::Array { count, .. } => Ok(self.iconst(types::I64, count)),
            _ => Err(unsupported()),
        }
    }

    fn constant_index(
        &mut self,
        cursor: Cursor,
        (offset, from_end): (u64, bool),
        layout: LayoutId,
    ) -> Lowered<Cursor> {
        let mut index = self.iconst(types::I64, offset);
        if from_end {
            let length = self.length(cursor)?;
            index = self.builder.ins().isub(length, index);
        }
        self.element(cursor, index, layout)
    }

    fn subslice(
        &mut self,
        cursor: Cursor,
        (from, to, from_end): (u64, u64, bool),
        layout: LayoutId,
    ) -> Lowered<Cursor> {
        let slice = is_slice(self.layout(cursor.layout)?);
        let start = self.iconst(types::I64, from);
        let mut result = self.element(cursor, start, layout)?;
        if slice && from_end {
            let length = self.length(cursor)?;
            let cut = self.iconst(types::I64, from + to);
            result.meta = Some(self.builder.ins().isub(length, cut));
        } else if slice {
            result.meta = Some(self.iconst(types::I64, to - from));
        }
        Ok(result)
    }

    pub(super) fn read(&mut self, place: &Place) -> Lowered<Val> {
        match self.place(place)? {
            PlaceRef::Local(index) => self.read_local(index),
            PlaceRef::Memory(cursor) => self.load(cursor.addr, cursor.layout),
        }
    }

    pub(super) fn write(&mut self, place: &Place, value: Val) -> Lowered<()> {
        match self.place(place)? {
            PlaceRef::Local(index) => self.assign_local(index, value),
            PlaceRef::Memory(cursor) => self.store(cursor.addr, cursor.layout, value),
        }
    }

    /// The memory of a place; an SSA local has none.
    pub(super) fn memory(&mut self, place: &Place) -> Lowered<Cursor> {
        match self.place(place)? {
            PlaceRef::Memory(cursor) => Ok(cursor),
            PlaceRef::Local(_) => Err(unsupported()),
        }
    }
}

/// The place behind a pointer value.
pub(super) fn deref_value(value: Val, layout: LayoutId) -> Lowered<Cursor> {
    let (addr, meta) = match value {
        Val::Scalar(addr) => (addr, None),
        Val::Pair(addr, meta) => (addr, Some(meta)),
        Val::None | Val::Wide(_) | Val::Memory(_) => return Err(unsupported()),
    };
    Ok(Cursor { addr, meta, layout })
}
