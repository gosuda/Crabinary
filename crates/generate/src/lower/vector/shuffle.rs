//! Lane shuffle construction.

use cranelift_codegen::ir::{ConstantData, InstBuilder, Type, Value, types};
use instance::constant::{Allocation, ConstScalar, ConstValue, Constant, Relocation};
use instance::layout::{Repr, Scalar};
use instance::mir::Operand;

use super::super::intrinsic::Intrinsic;
use super::super::memory::Val;
use super::wide::Shape;
use super::{
    Lowered, Lowerer, MAX_REGISTERS, ensure, first_register, register_type, unsupported,
    vector_value,
};

/// Both shuffle inputs as byte vectors, in lane index order.
#[derive(Clone, Copy)]
struct Sources {
    registers: [Value; 2 * MAX_REGISTERS],
    count: usize,
    /// The register type of the inputs.
    ty: Type,
    /// The lanes of one whole input.
    lanes: u32,
}

impl Lowerer<'_> {
    pub(super) fn shuffle(&mut self, call: &Intrinsic<'_>) -> Lowered<Val> {
        let sources = self.shuffle_sources(call)?;
        let dest = self.shuffle_dest(call, sources.ty)?;
        let operand = call.args.get(2).ok_or_else(unsupported)?;
        let count = u32::try_from(dest.count).map_err(|_| unsupported())?;
        let indices = self.shuffle_indices(operand, dest.ty.lane_count() * count, sources.lanes)?;
        self.shuffle_registers(&sources, &indices, dest)
    }

    fn shuffle_sources(&mut self, call: &Intrinsic<'_>) -> Lowered<Sources> {
        let shape = self.argument_shape(call, 0)?;
        let left = self.registers(call, 0, shape)?;
        let right = self.registers(call, 1, shape)?;
        let ty = checked_shuffle_source(self.type_of(first_register(left)))?;
        ensure(self.type_of(first_register(right)) == ty)?;
        let mut registers = [first_register(left); 2 * MAX_REGISTERS];
        let inputs = left.as_slice().iter().chain(right.as_slice());
        for (slot, &register) in registers.iter_mut().zip(inputs) {
            *slot = self.retype(register, types::I8X16);
        }
        Ok(Sources {
            registers,
            count: 2 * left.as_slice().len(),
            ty,
            lanes: self.lane_count(left),
        })
    }

    fn shuffle_dest(&self, call: &Intrinsic<'_>, source: Type) -> Lowered<Shape> {
        let dest = match self.dest_shape(call)? {
            Some(shape) => shape,
            None => Shape {
                ty: register_type(self.layout(call.dest)?)?,
                count: 1,
            },
        };
        checked_shuffle_dest(dest.ty, source)?;
        Ok(dest)
    }

    fn shuffle_registers(
        &mut self,
        sources: &Sources,
        indices: &[u32],
        dest: Shape,
    ) -> Lowered<Val> {
        let inputs = &sources.registers[..sources.count];
        let mut results = [inputs[0]; MAX_REGISTERS];
        let chunks = indices.chunks(dest.ty.lane_count() as usize);
        for (result, chunk) in results.iter_mut().zip(chunks) {
            *result = self.shuffle_register(inputs, chunk, dest.ty)?;
        }
        vector_value(&results[..dest.count])
    }

    fn shuffle_register(
        &mut self,
        inputs: &[Value],
        indices: &[u32],
        dest: Type,
    ) -> Lowered<Value> {
        let width = dest.lane_type().bits() / 8;
        let shuffled = chained_shuffle(inputs, indices, width, |pair, mask| {
            self.shuffle_pair(pair, mask)
        });
        self.shuffle_result(shuffled, dest)
    }

    fn shuffle_pair(&mut self, (left, right): (Value, Value), mask: u128) -> Value {
        let bytes = mask.to_le_bytes();
        let immediate = self
            .builder
            .func
            .dfg
            .immediates
            .push(ConstantData::from(bytes.as_ref()));
        self.builder.ins().shuffle(left, right, immediate)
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

/// One destination register: a shuffle of the first two inputs, then one
/// further shuffle for each other input that a lane selects from. `indices`
/// count lanes of `width` bytes through all of `inputs`.
fn chained_shuffle<T: Copy>(
    inputs: &[T],
    indices: &[u32],
    width: u32,
    mut shuffle: impl FnMut((T, T), u128) -> T,
) -> T {
    let source_lanes = 16 / width;
    let selected = relocated(
        indices,
        |_, index| {
            if index < 2 * source_lanes { index } else { 0 }
        },
    );
    let mask = shuffle_mask(&selected[..indices.len()], width, source_lanes);
    let mut shuffled = shuffle((inputs[0], inputs[1]), mask);
    for (position, &input) in (0u32..).zip(inputs).skip(2) {
        if indices.iter().all(|index| index / source_lanes != position) {
            continue;
        }
        let selected = relocated(indices, |lane, index| {
            chained_lane(lane, index, position, source_lanes)
        });
        let mask = shuffle_mask(&selected[..indices.len()], width, source_lanes);
        shuffled = shuffle((shuffled, input), mask);
    }
    shuffled
}

/// Where a further shuffle takes `lane` from: the new input, at `position`
/// among all inputs, or the same lane of the result so far.
fn chained_lane(lane: u32, index: u32, position: u32, source_lanes: u32) -> u32 {
    if index / source_lanes == position {
        source_lanes + index % source_lanes
    } else {
        lane
    }
}

/// The lane indices of one native shuffle, mapped from indices into all inputs.
fn relocated(indices: &[u32], local: impl Fn(u32, u32) -> u32) -> [u32; 16] {
    let mut selected = [0; 16];
    for ((lane, &index), slot) in (0u32..).zip(indices).zip(&mut selected) {
        *slot = local(lane, index);
    }
    selected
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
    use super::{chained_shuffle, shuffle_mask};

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

    /// The byte-level meaning of one Cranelift `shuffle`.
    fn shuffle_bytes((left, right): ([u8; 16], [u8; 16]), mask: u128) -> [u8; 16] {
        mask.to_le_bytes()
            .map(|at| [left, right].as_flattened()[usize::from(at)])
    }

    /// Every byte of the eight inputs is distinct, so a destination lane holds
    /// the expected bytes only if it came from the expected input lane.
    fn check_chain(indices: &[u32], width: u32) {
        let bytes: Vec<u8> = (0..128).collect();
        let (inputs, _) = bytes.as_chunks::<16>();
        let register = chained_shuffle(inputs, indices, width, shuffle_bytes);
        let width = width as usize;
        for (lane, &index) in register.chunks(width).zip(indices) {
            let start = index as usize * width;
            assert_eq!(lane, &bytes[start..start + width]);
        }
    }

    /// Chains over byte, four-byte and eight-byte lanes.
    fn check_eight_input_chains() {
        check_chain(
            &[
                127, 0, 17, 34, 51, 68, 85, 102, 119, 15, 16, 31, 32, 63, 64, 95,
            ],
            1,
        );
        check_chain(&[31, 0, 5, 30], 4);
        check_chain(&[9, 9], 8);
    }

    #[test]
    fn lanes_gathered_from_all_eight_inputs() {
        check_eight_input_chains();
    }
}
