//! x86 intrinsics: `pause` and the SSSE3 byte shuffle.

use cranelift_codegen::ir::{ConstantData, InstBuilder, types};
use instance::layout::{Repr, Scalar};
use instance::mir::Operand;

use super::super::intrinsic::{Handler, Intrinsic};
use super::super::memory::Val;
use super::shuffle::shuffle_mask;
use super::{Lowered, Lowerer, ensure, register_type, unsupported};

pub(crate) const HANDLERS: &[(&str, Handler)] = &[
    ("llvm.x86.sse2.pause", |_, _| Ok(Val::None)),
    ("llvm.x86.ssse3.pshuf.b.128", |lowerer, call| {
        lowerer.pshufb(call)
    }),
];

impl Lowerer<'_> {
    fn pshufb(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let data = self.vector_argument(call, 0)?;
        ensure(self.type_of(data).bits() == 128)?;
        let operand = call.args.get(1).ok_or_else(unsupported)?;
        let bytes = self.pshuf_control_bytes(operand)?;
        let indices = pshuf_indices(&bytes);
        let mask = shuffle_mask(&indices, 1, 16);
        let immediate = self
            .builder
            .func
            .dfg
            .immediates
            .push(ConstantData::from(mask.to_le_bytes().as_ref()));
        let zero_lane = self.iconst(types::I8, 0);
        let zero = self.builder.ins().splat(types::I8X16, zero_lane);
        let data = self.retype(data, types::I8X16);
        let shuffled = self.builder.ins().shuffle(data, zero, immediate);
        let dest = register_type(self.layout(call.dest)?)?;
        ensure(dest.bits() == 128)?;
        Ok(Val::Scalar(self.retype(shuffled, dest)))
    }

    fn pshuf_control_bytes(&self, operand: &Operand) -> Lowered<Vec<u8>> {
        let Operand::Constant(id) = operand else {
            return Err(unsupported());
        };
        let constant = self.body.constant(*id).ok_or_else(unsupported)?;
        let layout = self.layout(constant.layout)?;
        let Repr::Vector { element, count } = layout.repr else {
            return Err(unsupported());
        };
        ensure(count == 16)?;
        let Scalar::Int { bits: 8, .. } = element else {
            return Err(unsupported());
        };
        self.shuffle_index_bytes(constant, 16)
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
