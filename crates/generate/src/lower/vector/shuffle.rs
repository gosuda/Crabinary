//! Lane shuffle construction.

use cranelift_codegen::ir::{ConstantData, InstBuilder, Type, Value, types};
use instance::constant::{Allocation, ConstScalar, ConstValue, Constant, Relocation};
use instance::layout::{Repr, Scalar};
use instance::mir::Operand;

use super::super::intrinsic::Intrinsic;
use super::super::memory::Val;
use super::{Lowered, Lowerer, ensure, register_type, unsupported};

impl Lowerer<'_> {
    pub(super) fn shuffle(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let (left, right) = self.vector_pair(call)?;
        let source = checked_shuffle_source(self.type_of(left))?;
        let dest = register_type(self.layout(call.dest)?)?;
        checked_shuffle_dest(dest, source)?;
        let operand = call.args.get(2).ok_or_else(unsupported)?;
        let indices = self.shuffle_indices(operand, dest.lane_count(), source.lane_count())?;
        let mask = shuffle_mask(&indices, source.lane_type().bits() / 8, source.lane_count());
        let bytes = mask.to_le_bytes();
        let immediate = self
            .builder
            .func
            .dfg
            .immediates
            .push(ConstantData::from(bytes.as_ref()));
        let left = self.retype(left, types::I8X16);
        let right = self.retype(right, types::I8X16);
        let shuffled = self.builder.ins().shuffle(left, right, immediate);
        Ok(Val::Scalar(self.shuffle_result(shuffled, dest)?))
    }

    fn shuffle_result(&mut self, shuffled: Value, dest: Type) -> Lowered<Value> {
        if dest.bits() == 128 {
            return Ok(self.retype(shuffled, dest));
        }
        let address = self.slot(16, 16)?;
        self.store_at(address, shuffled);
        Ok(self.load_as(dest, address))
    }

    fn shuffle_indices(
        &self,
        operand: &Operand,
        lanes: u32,
        source_lanes: u32,
    ) -> Lowered<Vec<u32>> {
        let Operand::Constant(id) = operand else {
            return Err(unsupported());
        };
        let constant = self.body.constant(*id).ok_or_else(unsupported)?;
        let layout = self.layout(constant.layout)?;
        let Repr::Vector { element, count } = layout.repr else {
            return Err(unsupported());
        };
        ensure(count == u64::from(lanes))?;
        let Scalar::Int { bits: width, .. } = element else {
            return Err(unsupported());
        };
        ensure(matches!(width, 8 | 16 | 32 | 64))?;
        let elem = (width / 8) as usize;
        let bytes = self.shuffle_index_bytes(constant, lanes as usize * elem)?;
        decode_lane_indices(&bytes, elem, lanes, source_lanes)
    }

    pub(super) fn shuffle_index_bytes(
        &self,
        constant: &Constant,
        total: usize,
    ) -> Lowered<Vec<u8>> {
        match &constant.value {
            ConstValue::Scalar(ConstScalar::Int(bits)) => scalar_index_bytes(*bits, total),
            ConstValue::Indirect { alloc, offset } => {
                let allocation = self.body.allocation(*alloc).ok_or_else(unsupported)?;
                indirect_index_bytes(allocation, *offset, total)
            }
            _ => Err(unsupported()),
        }
    }
}

fn checked_shuffle_source(source: Type) -> Lowered<Type> {
    ensure(source.bits() == 128 && source.lane_type().bits().is_multiple_of(8))?;
    Ok(source)
}

fn checked_shuffle_dest(dest: Type, source: Type) -> Lowered<()> {
    ensure(dest.is_vector() && dest.bits() <= 128 && dest.lane_count() <= 16)?;
    ensure(dest.lane_type().bits() == source.lane_type().bits())?;
    Ok(())
}

pub(super) fn shuffle_mask(indices: &[u32], elem_bytes: u32, source_lanes: u32) -> u128 {
    let mut mask = 0u128;
    for byte in 0..16u32 {
        let lane = (byte / elem_bytes) as usize;
        let selected =
            selected_byte_offset(indices.get(lane).copied(), byte, elem_bytes, source_lanes);
        mask |= selected << (byte * 8);
    }
    mask
}

fn selected_byte_offset(index: Option<u32>, byte: u32, elem_bytes: u32, source_lanes: u32) -> u128 {
    let within = u128::from(byte % elem_bytes);
    let width = u128::from(elem_bytes);
    match index {
        Some(index) if index < source_lanes => u128::from(index) * width + within,
        Some(index) => 16 + (u128::from(index) - u128::from(source_lanes)) * width + within,
        None => 0,
    }
}

fn decode_lane_indices(
    bytes: &[u8],
    elem_bytes: usize,
    lanes: u32,
    source_lanes: u32,
) -> Lowered<Vec<u32>> {
    let mut indices = Vec::with_capacity(lanes as usize);
    for chunk in bytes.chunks_exact(elem_bytes) {
        let value = chunk
            .iter()
            .enumerate()
            .fold(0u64, |value, (offset, byte)| {
                value | u64::from(*byte) << (offset * 8)
            });
        ensure(value < u64::from(source_lanes) * 2)?;
        indices.push(u32::try_from(value).map_err(|_| unsupported())?);
    }
    ensure(indices.len() == lanes as usize)?;
    Ok(indices)
}

fn scalar_index_bytes(bits: u128, total: usize) -> Lowered<Vec<u8>> {
    ensure(total <= 16)?;
    Ok(bits.to_le_bytes()[..total].to_vec())
}

fn indirect_index_bytes(allocation: &Allocation, offset: u64, total: usize) -> Lowered<Vec<u8>> {
    let start = usize::try_from(offset).map_err(|_| unsupported())?;
    let slice = allocation
        .bytes
        .get(start..start + total)
        .ok_or_else(unsupported)?;
    let total_u64 = u64::try_from(total).map_err(|_| unsupported())?;
    ensure(range_is_unrelocated(
        &allocation.relocations,
        offset,
        total_u64,
    ))?;
    Ok(slice.to_vec())
}

fn range_is_unrelocated(relocations: &[Relocation], start: u64, total: u64) -> bool {
    for relocation in relocations {
        if relocation.offset + 8 <= start || relocation.offset >= start + total {
            continue;
        }
        return false;
    }
    true
}

/// Byte order: `to_le_bytes()[i]` is Cranelift mask byte `i`, hex literals
/// read byte 15 down to byte 0, and byte `i` is at bits `8*i`.
#[cfg(test)]
mod tests {
    use super::shuffle_mask;

    /// Asserts the mask and its little-endian bytes for one index list.
    fn check_mask(indices: &[u32], width: u32, source_lanes: u32, mask: u128, bytes: [u8; 16]) {
        assert_eq!(shuffle_mask(indices, width, source_lanes), mask);
        assert_eq!(
            shuffle_mask(indices, width, source_lanes).to_le_bytes(),
            bytes
        );
    }

    #[test]
    fn low_identity_i8() {
        check_mask(
            &(0..16).collect::<Vec<u32>>(),
            1,
            16,
            0x0f0e_0d0c_0b0a_0908_0706_0504_0302_0100,
            [0, 1, 2, 3, 4, 5, 6, 7, 8, 9, 10, 11, 12, 13, 14, 15],
        );
    }

    #[test]
    fn all_high_i8() {
        check_mask(
            &(16..32).collect::<Vec<u32>>(),
            1,
            16,
            0x1f1e_1d1c_1b1a_1918_1716_1514_1312_1110,
            [
                16, 17, 18, 19, 20, 21, 22, 23, 24, 25, 26, 27, 28, 29, 30, 31,
            ],
        );
    }

    #[test]
    fn reversed_i32_lanes() {
        check_mask(
            &[3, 2, 1, 0],
            4,
            4,
            0x0302_0100_0706_0504_0b0a_0908_0f0e_0d0c,
            [12, 13, 14, 15, 8, 9, 10, 11, 4, 5, 6, 7, 0, 1, 2, 3],
        );
    }

    #[test]
    fn eight_lane_i8_destination_from_sixteen_lane_source() {
        check_mask(
            &(0..8).collect::<Vec<u32>>(),
            1,
            16,
            0x0000_0000_0000_0000_0706_0504_0302_0100,
            [0, 1, 2, 3, 4, 5, 6, 7, 0, 0, 0, 0, 0, 0, 0, 0],
        );
    }
}
