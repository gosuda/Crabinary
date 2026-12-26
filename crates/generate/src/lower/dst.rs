//! `size_of_val` and `align_of_val`: constants for sized types, computed from
//! the pointer metadata for slices, trait objects and structs that end in one.

use cranelift_codegen::ir::{InstBuilder, Value, types};
use instance::layout::{Fields, LayoutId, Repr, Tail};

use super::intrinsic::Intrinsic;
use super::memory::Val;
use super::{Lowered, Lowerer, construct, unsupported};

/// The byte size and alignment of one value.
#[derive(Clone, Copy)]
struct Extent {
    size: Value,
    align: Value,
}

impl Lowerer<'_> {
    pub(super) fn size_of_val(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        Ok(Val::Scalar(self.value_extent(call)?.size))
    }

    pub(super) fn align_of_val(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        Ok(Val::Scalar(self.value_extent(call)?.align))
    }

    fn value_extent(&mut self, call: &Intrinsic<'_>) -> Lowered<Extent> {
        let [id] = call.type_args else {
            return Err(construct("memory-access"));
        };
        let meta = match self.argument_value(call, 0)? {
            Val::Pair(_, meta) => Some(meta),
            _ => None,
        };
        self.extent(*id, meta)
    }

    fn extent(&mut self, id: LayoutId, meta: Option<Value>) -> Lowered<Extent> {
        let layout = self.layout(id)?;
        let Repr::Memory(tail @ (Tail::Slice | Tail::TraitObject)) = layout.repr else {
            return Ok(Extent {
                size: self.iconst(types::I64, layout.size),
                align: self.iconst(types::I64, layout.align),
            });
        };
        let meta = meta.ok_or_else(unsupported)?;
        match &layout.fields {
            Fields::Array { stride, .. } => {
                let stride = self.iconst(types::I64, *stride);
                Ok(Extent {
                    size: self.builder.ins().imul(meta, stride),
                    align: self.iconst(types::I64, layout.align),
                })
            }
            Fields::Primitive if tail == Tail::TraitObject => {
                let size = self.add_offset(meta, 8);
                let align = self.add_offset(meta, 16);
                Ok(Extent {
                    size: self.load_as(types::I64, size),
                    align: self.load_as(types::I64, align),
                })
            }
            Fields::Offsets(fields) => {
                let (offset, field) = fields
                    .iter()
                    .rev()
                    .find(|field| self.is_unsized(field.layout))
                    .map(|field| (field.offset, field.layout))
                    .ok_or_else(unsupported)?;
                let tail = self.extent(field, Some(meta))?;
                Ok(self.struct_extent(layout.align, offset, tail))
            }
            _ => Err(construct("memory-access")),
        }
    }

    fn is_unsized(&self, id: LayoutId) -> bool {
        self.layout(id).is_ok_and(|layout| {
            matches!(layout.repr, Repr::Memory(Tail::Slice | Tail::TraitObject))
        })
    }

    /// A struct whose tail field starts at `offset`, rounded up to the tail
    /// alignment; the size is rounded up to the struct alignment.
    fn struct_extent(&mut self, align: u64, offset: u64, tail: Extent) -> Extent {
        let sized = self.iconst(types::I64, align);
        let align = self.builder.ins().umax(sized, tail.align);
        let offset = self.iconst(types::I64, offset);
        let offset = self.round_up(offset, tail.align);
        let end = self.builder.ins().iadd(offset, tail.size);
        Extent {
            size: self.round_up(end, align),
            align,
        }
    }

    fn round_up(&mut self, value: Value, align: Value) -> Value {
        let bias = self.builder.ins().iadd_imm_s(align, -1);
        let biased = self.builder.ins().iadd(value, bias);
        let mask = self.builder.ins().ineg(align);
        self.builder.ins().band(biased, mask)
    }
}
