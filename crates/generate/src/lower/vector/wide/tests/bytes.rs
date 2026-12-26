//! Byte vectors built lane by lane, linked into a Rust host and run.

use std::io;

use cranelift_codegen::ir::{InstBuilder, Type, Value, types};
use cranelift_codegen::isa::TargetFrontendConfig;
use cranelift_frontend::FunctionBuilder;

use super::super::permute_bytes;
use super::{Case, Lowered, Lowerer, check, lowered};

const PERMUTE_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(low: u64, high: u64, half: u64) -> u64;
}

fn main() {
    let (low, high) = (0x1716_1514_1312_1110, 0x1f1e_1d1c_1b1a_1918);
    let halves = [0, 1].map(|half| gen_narrow(low, high, half).to_le_bytes());
    let expected = [
        0xe0, 0x10, 0x1f, 0xef, 0x1e, 0x11, 0xe1, 0xee, 0x18, 0x18, 0xe7, 0xe7, 0x17, 0x12, 0xec,
        0x1c,
    ];
    assert_eq!(halves.concat(), expected);
}
"#;

const PACK_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(a: u64, b: u64, c: u64, d: u64, half: u64) -> u64;
}

fn main() {
    let words: [i16; 16] = [
        i16::MIN, -255, -1, 0, 1, 127, 128, 254,
        255, 256, 257, i16::MAX, -256, 200, 0x0100, 42,
    ];
    let [a, b, c, d] = std::array::from_fn(|quarter| {
        words[quarter * 4..][..4]
            .iter()
            .rev()
            .fold(0, |bits, word| bits << 16 | u64::from(word.cast_unsigned()))
    });
    let halves = [0, 1].map(|half| gen_narrow(a, b, c, d, half).to_le_bytes());
    let expected = [0, 0, 0, 0, 1, 127, 128, 254, 255, 255, 255, 255, 0, 200, 255, 42];
    assert_eq!(halves.concat(), expected);
}
"#;

const SHUFFLE_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(data_low: u64, data_high: u64, low: u64, high: u64, half: u64) -> u64;
}

fn shuffled(control: [u8; 16]) -> Vec<u8> {
    let (data_low, data_high) = (0xa7a6_a5a4_a3a2_a1a0, 0xafae_adac_abaa_a9a8);
    let word = u128::from_le_bytes(control);
    let low = u64::try_from(word & u128::from(u64::MAX)).expect("low half");
    let high = u64::try_from(word >> 64).expect("high half");
    [0, 1]
        .map(|half| gen_narrow(data_low, data_high, low, high, half).to_le_bytes())
        .concat()
}

fn main() {
    let mixed = [
        0x00, 0x0f, 0x05, 0x05, 0x80, 0xff, 0x13, 0x7e, 0x8a, 0x01, 0x01, 0x0e, 0x40, 0x0a, 0x90,
        0x03,
    ];
    let expected = [
        0xa0, 0xaf, 0xa5, 0xa5, 0, 0, 0xa3, 0xae, 0, 0xa1, 0xa1, 0xae, 0xa0, 0xaa, 0, 0xa3,
    ];
    assert_eq!(shuffled(mixed), expected);
    let reversed = std::array::from_fn(|lane| 15 - u8::try_from(lane).expect("lane"));
    let expected: [u8; 16] = std::array::from_fn(|lane| 0xaf - u8::try_from(lane).expect("lane"));
    assert_eq!(shuffled(reversed), expected);
}
"#;

/// Bytes of both inputs out of order, with repeats and both ends of each.
const PERMUTATION: [u8; 16] = [31, 0, 15, 16, 14, 1, 30, 17, 8, 8, 24, 24, 7, 2, 19, 12];

const PERMUTE: Case = Case {
    name: "byte-permute",
    params: 3,
    build: permute_half,
    host: PERMUTE_HOST,
};

const PACK: Case = Case {
    name: "word-pack",
    params: 5,
    build: pack_half,
    host: PACK_HOST,
};

const SHUFFLE: Case = Case {
    name: "byte-shuffle",
    params: 5,
    build: shuffle_half,
    host: SHUFFLE_HOST,
};

/// The vector of type `ty` whose low and high halves are `halves[..2]`.
pub(super) fn vector_of(lowerer: &mut Lowerer<'_>, halves: &[Value], ty: Type) -> Value {
    let vector = lowerer.builder.ins().splat(types::I64X2, halves[0]);
    let vector = lowerer.builder.ins().insertlane(vector, halves[1], 1);
    lowerer.retype(vector, ty)
}

/// The high half of `vector` when `high` is not zero, else the low half.
pub(super) fn half_of(lowerer: &mut Lowerer<'_>, vector: Value, high: Value) -> Value {
    let halves = lowerer.retype(vector, types::I64X2);
    let [low, top] = [0, 1].map(|half| lowerer.builder.ins().extractlane(halves, half));
    lowerer.builder.ins().select(high, top, low)
}

/// Half `arguments[2]` of `PERMUTATION` over the `i8x16` made of `arguments[0]`
/// and `arguments[1]`, followed by its complement.
fn permuted(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    let left = vector_of(lowerer, arguments, types::I8X16);
    let right = lowerer.builder.ins().bnot(left);
    let mask = u128::from_le_bytes(PERMUTATION);
    let bytes = permute_bytes(&mut lowerer.builder, [left, right], mask)?;
    Ok(half_of(lowerer, bytes, arguments[2]))
}

/// Half `arguments[4]` of the bytes packed from the two `i16x8` values made of
/// `arguments[..4]`.
fn packed(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    let words = [0, 2].map(|at| vector_of(lowerer, &arguments[at..], types::I16X8));
    let bytes = lowerer.pack_unsigned(words)?;
    Ok(half_of(lowerer, bytes, arguments[4]))
}

/// Half `arguments[4]` of the bytes of `arguments[..2]` shuffled by the control
/// bytes of `arguments[2..4]`.
fn shuffled(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    let [data, control] = [0, 2].map(|at| vector_of(lowerer, &arguments[at..], types::I8X16));
    let bytes = lowerer.shuffle_bytes_dynamic(data, control)?;
    Ok(half_of(lowerer, bytes, arguments[4]))
}

fn permute_half(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, permuted)
}

fn pack_half(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, packed)
}

fn shuffle_half(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, shuffled)
}

#[test]
fn byte_permutation_runs_on_the_baseline_target() -> io::Result<()> {
    check(&PERMUTE)
}

#[test]
fn signed_words_pack_to_saturated_unsigned_bytes() -> io::Result<()> {
    check(&PACK)
}

#[test]
fn run_time_control_shuffles_bytes_like_pshufb() -> io::Result<()> {
    check(&SHUFFLE)
}
