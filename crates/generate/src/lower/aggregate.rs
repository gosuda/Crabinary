//! Aggregate and repeat rvalues.

use cranelift_codegen::ir::condcodes::IntCC;
use cranelift_codegen::ir::{BlockArg, InstBuilder, Value, types};
use instance::layout::{Fields, LayoutId, Variants};
use instance::mir::Operand;

use super::discriminant::variant_at;
use super::memory::Val;
use super::place::field_offset;
use super::{Lowered, Lowerer, construct, ensure};

/// Repeats above this count loop instead of unrolling.
const UNROLL: u64 = 16;

impl Lowerer<'_> {
    /// A struct, tuple, variant, union, array or wide pointer. It is built in a
    /// fresh slot, so no operand aliases the result.
    pub(super) fn aggregate(
        &mut self,
        dest: LayoutId,
        variant: u32,
        fields: &[Operand],
    ) -> Lowered<Val> {
        let layout = self.layout(dest)?;
        let address = self.slot(layout.size, layout.align)?;
        self.variant_fields(address, dest, variant, fields)?;
        self.set_tag(address, dest, variant)?;
        self.load(address, dest)
    }

    pub(super) fn wide_pointer(
        &mut self,
        dest: LayoutId,
        data: &Operand,
        metadata: &Operand,
    ) -> Lowered<Val> {
        let layout = self.layout(dest)?;
        let address = self.slot(layout.size, layout.align)?;
        self.pointer_parts(address, dest, data, metadata)?;
        self.load(address, dest)
    }

    fn pointer_parts(
        &mut self,
        address: Value,
        dest: LayoutId,
        data: &Operand,
        metadata: &Operand,
    ) -> Lowered<()> {
        let data = self.value(data)?;
        let value = match self.operand(metadata)?.0 {
            Val::None => Val::Scalar(data),
            Val::Scalar(meta) => Val::Pair(data, meta),
            Val::Pair(..) | Val::Wide(_) | Val::Memory(_) => return Err(construct("aggregate")),
        };
        self.store(address, dest, value)
    }

    fn variant_fields(
        &mut self,
        address: Value,
        dest: LayoutId,
        variant: u32,
        fields: &[Operand],
    ) -> Lowered<()> {
        let layout = self.layout(dest)?;
        let target = match &layout.variants {
            Variants::Multiple { variants, .. } => variant_at(variants, variant)?.layout,
            Variants::Empty | Variants::Single { .. } => dest,
        };
        let shape = &self.layout(target)?.fields;
        for (index, operand) in (0..).zip(fields) {
            let offset = field_offset(shape, index)?;
            let at = self.add_offset(address, offset);
            let (value, id) = self.operand(operand)?;
            self.store(at, id, value)?;
        }
        Ok(())
    }

    pub(super) fn repeat(&mut self, dest: LayoutId, value: &Operand, count: u64) -> Lowered<Val> {
        let layout = self.layout(dest)?;
        let Fields::Array { stride, .. } = layout.fields else {
            return Err(construct("aggregate"));
        };
        let address = self.slot(layout.size, layout.align)?;
        let (value, id) = self.operand(value)?;
        if layout.size == 0 {
            return Ok(Val::None);
        }
        ensure(stride > 0)?;
        if count <= UNROLL {
            self.repeat_unrolled(address, (id, value), (stride, count))?;
        } else {
            self.repeat_loop(address, (id, value), (stride, count))?;
        }
        self.load(address, dest)
    }

    fn repeat_unrolled(
        &mut self,
        address: Value,
        (id, value): (LayoutId, Val),
        (stride, count): (u64, u64),
    ) -> Lowered<()> {
        for index in 0..count {
            let at = self.add_offset(address, stride * index);
            self.store(at, id, value)?;
        }
        Ok(())
    }

    fn repeat_loop(
        &mut self,
        address: Value,
        (id, value): (LayoutId, Val),
        (stride, count): (u64, u64),
    ) -> Lowered<()> {
        let header = self.builder.create_block();
        let index = self.builder.append_block_param(header, types::I64);
        let done = self.builder.create_block();
        let zero = self.iconst(types::I64, 0);
        self.builder.ins().jump(header, &[BlockArg::Value(zero)]);
        self.builder.switch_to_block(header);
        let stride = self.iconst(types::I64, stride);
        let offset = self.builder.ins().imul(index, stride);
        let at = self.builder.ins().iadd(address, offset);
        self.store(at, id, value)?;
        let next = self.builder.ins().iadd_imm_u(index, 1);
        let count = self.iconst(types::I64, count);
        let more = self
            .builder
            .ins()
            .icmp(IntCC::UnsignedLessThan, next, count);
        self.builder
            .ins()
            .brif(more, header, &[BlockArg::Value(next)], done, &[]);
        self.builder.switch_to_block(done);
        Ok(())
    }
}
