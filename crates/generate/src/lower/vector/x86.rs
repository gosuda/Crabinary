//! x86 intrinsics: `pause`, the SSSE3 and AVX2 byte shuffles and the SSE2
//! unsigned pack.

use cranelift_codegen::ir::{InstBuilder, Value, types};
use instance::layout::{Repr, Scalar};
use instance::mir::Operand;

use super::super::temporary_memory_address;
use super::shuffle::shuffle_mask;
use super::wide::{Shape, permute_bytes, read_lane, write_lane};
use super::{Handler, Intrinsic, Registers, Val};
use super::{Lowered, Lowerer, ensure, register_type, unsupported};

pub(super) const HANDLERS: &[(&str, Handler)] = &[
    ("llvm.x86.sse2.pause", |_, _| Ok(Val::None)),
    ("llvm.x86.avx.vzeroupper", |_, _| Ok(Val::None)),
    ("llvm.x86.ssse3.pshuf.b.128", |lowerer, call| {
        lowerer.pshufb(call)
    }),
    ("llvm.x86.avx2.pshuf.b", |lowerer, call| {
        lowerer.pshufb_lanes(call)
    }),
    ("llvm.x86.sse2.packuswb.128", |lowerer, call| {
        lowerer.packuswb(call)
    }),
];

impl Lowerer<'_> {
    fn pshufb(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let data = self.byte_argument(call, 0)?;
        let shuffled = self.shuffle_bytes(call, data)?;
        let dest = register_type(self.layout_of(call.dest)?)?;
        ensure(dest.bits() == 128)?;
        Ok(Val::Scalar(self.retype(shuffled, dest)))
    }

    fn pshufb_lanes(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let shape = self.two_byte_lanes(call)?;
        let data = self.registers(call, 0, Some(shape))?;
        let operand = call.args.get(1).ok_or_else(unsupported)?;
        if let Operand::Constant(_) = operand {
            let control = self.pshuf_control_bytes(operand, 32)?;
            return self.permute_lanes(data, &control);
        }
        let control = self.registers(call, 1, Some(shape))?;
        self.shuffle_lanes_dynamic(data, control)
    }

    /// The shape of a destination of two `i8x16` lanes.
    fn two_byte_lanes(&self, call: &Intrinsic<'_>) -> Lowered<Shape> {
        let shape = self.dest_shape(call)?.ok_or_else(unsupported)?;
        ensure(shape.ty == types::I8X16 && shape.count == 2)?;
        Ok(shape)
    }

    /// `permute_control` of each 128-bit lane of `data` by the 16 bytes of
    /// `control` at the same position.
    pub(super) fn permute_lanes(&mut self, data: Registers, control: &[u8]) -> Lowered<Val> {
        let mut lanes = control.as_chunks::<16>().0.iter();
        self.per_register([data], |lowerer, [data]| {
            let control = lanes.next().ok_or_else(unsupported)?;
            lowerer.permute_control(data, control)
        })
    }

    /// `shuffle_bytes_dynamic` of each 128-bit lane of `data` by the register
    /// of `control` at the same position.
    pub(super) fn shuffle_lanes_dynamic(
        &mut self,
        data: Registers,
        control: Registers,
    ) -> Lowered<Val> {
        self.per_register([data, control], |lowerer, [data, control]| {
            lowerer.shuffle_bytes_dynamic(data, control)
        })
    }

    fn byte_argument(&mut self, call: &Intrinsic<'_>, index: usize) -> Lowered<Value> {
        let value = self.vector_argument(call, index)?;
        ensure(self.type_of(value).bits() == 128)?;
        Ok(self.retype(value, types::I8X16))
    }

    fn shuffle_bytes(&mut self, call: &Intrinsic<'_>, data: Value) -> Lowered<Value> {
        let operand = call.args.get(1).ok_or_else(unsupported)?;
        if let Operand::Constant(_) = operand {
            return self.permute_constant(data, operand);
        }
        let control = self.byte_argument(call, 1)?;
        self.shuffle_bytes_dynamic(data, control)
    }

    fn permute_constant(&mut self, data: Value, operand: &Operand) -> Lowered<Value> {
        let control = self.pshuf_control_bytes(operand, 16)?;
        self.permute_control(data, &control)
    }

    /// `pshufb` of an `i8x16` with a control known at compile time.
    fn permute_control(&mut self, data: Value, control: &[u8]) -> Lowered<Value> {
        let indices = pshuf_indices(control);
        let mask = shuffle_mask(&indices, 1, 16);
        let zero = self.zero_bytes();
        permute_bytes(&mut self.builder, [data, zero], mask)
    }

    /// `pshufb` of two `i8x16` values with a control known only at run time:
    /// byte `i` of the result is byte `control[i] & 0x0f` of `data`, or zero
    /// when bit 7 of `control[i]` is set. Both go through 16-byte stack slots:
    /// without SSSE3, Cranelift lowers `swizzle` to a libcall that no object
    /// here provides.
    pub(super) fn shuffle_bytes_dynamic(&mut self, data: Value, control: Value) -> Lowered<Value> {
        let table = temporary_memory_address(self, 16, 16)?;
        self.store_mem(data, table, 0);
        let selectors = temporary_memory_address(self, 16, 16)?;
        self.store_mem(control, selectors, 0);
        let zero = self.zero_bytes();
        (0u8..16).try_fold(zero, |shuffled, to| {
            let selector = self.load_mem(types::I8, selectors, i32::from(to));
            let index = self.builder.ins().band_imm_u(selector, 0x0f);
            let index = self.builder.ins().uextend(types::I64, index);
            let at = self.builder.ins().iadd(table, index);
            let byte = self.load_mem(types::I8, at, 0);
            let cleared = self.builder.ins().sshr_imm_u(selector, 7);
            let byte = self.builder.ins().band_not(byte, cleared);
            write_lane(&mut self.builder, shuffled, byte, to)
        })
    }

    fn zero_bytes(&mut self) -> Value {
        let zero = self.builder.ins().iconst(types::I8, 0);
        self.builder.ins().splat(types::I8X16, zero)
    }

    fn pshuf_control_bytes(&self, operand: &Operand, total: usize) -> Lowered<Vec<u8>> {
        let Operand::Constant(id) = operand else {
            return Err(unsupported());
        };
        let constant = self.body.constant(*id).ok_or_else(unsupported)?;
        let layout = self.layout_of(constant.layout)?;
        let Repr::Vector { element, count } = layout.repr else {
            return Err(unsupported());
        };
        ensure(u64::try_from(total) == Ok(count))?;
        let Scalar::Int { bits: 8, .. } = element else {
            return Err(unsupported());
        };
        self.shuffle_index_bytes(constant, total)
    }

    fn packuswb(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let mut words = [
            self.vector_argument(call, 0)?,
            self.vector_argument(call, 1)?,
        ];
        for word in &mut words {
            ensure(self.type_of(*word).bits() == 128)?;
            *word = self.retype(*word, types::I16X8);
        }
        let packed = self.pack_unsigned(words)?;
        let dest = register_type(self.layout_of(call.dest)?)?;
        ensure(dest.bits() == 128)?;
        Ok(Val::Scalar(self.retype(packed, dest)))
    }

    /// The lanes of two `i16x8` values, the first value's first, each as a byte
    /// saturated to `0..=255`.
    pub(super) fn pack_unsigned(&mut self, words: [Value; 2]) -> Lowered<Value> {
        let zero = self.zero_bytes();
        let lowest = self.builder.ins().iconst(types::I16, 0);
        let highest = self.builder.ins().iconst(types::I16, 255);
        (0u8..16).try_fold(zero, |packed, to| {
            let word = words[usize::from(to / 8)];
            let lane = read_lane(&mut self.builder, word, to % 8)?;
            let lane = self.builder.ins().smax(lane, lowest);
            let lane = self.builder.ins().smin(lane, highest);
            let byte = self.builder.ins().ireduce(types::I8, lane);
            write_lane(&mut self.builder, packed, byte, to)
        })
    }
}

fn pshuf_selector(control: u8) -> u32 {
    if control & 0x80 != 0 {
        16
    } else {
        u32::from(control & 0x0f)
    }
}

fn pshuf_indices(bytes: &[u8]) -> Vec<u32> {
    bytes.iter().map(|byte| pshuf_selector(*byte)).collect()
}

#[cfg(test)]
mod tests {
    use super::{pshuf_indices, pshuf_selector};

    fn check_pshuf_selector() {
        assert_eq!(pshuf_selector(0x00), 0);
        assert_eq!(pshuf_selector(0x0f), 15);
        assert_eq!(pshuf_selector(0x10), 0);
        assert_eq!(pshuf_selector(0x7f), 15);
        assert_eq!(pshuf_selector(0x80), 16);
        assert_eq!(pshuf_selector(0xff), 16);
    }

    fn check_pshuf_indices() {
        let control = [
            0x00, 0x01, 0x0f, 0x10, 0x1f, 0x70, 0x7f, 0x80, 0xff, 0x8f, 0x05, 0xa5, 0x20, 0x40,
            0x60, 0x0e,
        ];
        let expected = vec![0, 1, 15, 0, 15, 0, 15, 16, 16, 16, 5, 16, 0, 0, 0, 14];
        assert_eq!(pshuf_indices(&control), expected);
    }

    #[test]
    fn selector_uses_low_nibble_unless_sign_bit_set() {
        check_pshuf_selector();
    }

    #[test]
    fn indices_map_each_control_byte() {
        check_pshuf_indices();
    }
}
