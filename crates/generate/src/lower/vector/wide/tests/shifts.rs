//! Lanes shifted each by its own count, linked into a Rust host and run.

use std::io;

use cranelift_codegen::ir::{Type, Value, types};
use cranelift_codegen::isa::TargetFrontendConfig;
use cranelift_frontend::FunctionBuilder;

use super::super::super::LaneSign;
use super::super::super::shift::ShiftKind;
use super::bytes::{half_of, vector_of};
use super::{Case, Lowered, Lowerer, check, lowered, registers};

/// Runs `gen_narrow` over both halves of an `i16x8` whose counts include 0, the
/// widest amount, and amounts at and above the lane width.
macro_rules! wide_host {
    ($expected:expr) => {
        concat!(
            r#"
unsafe extern "C" {
    safe fn gen_narrow(low: u64, high: u64, counts_low: u64, counts_high: u64, half: u64) -> u64;
}

fn halves(lanes: [u16; 8]) -> [u64; 2] {
    [0, 1].map(|half| {
        lanes[half * 4..][..4]
            .iter()
            .rev()
            .fold(0, |bits, &lane| bits << 16 | u64::from(lane))
    })
}

fn main() {
    let [low, high] = halves([0x8001, 0x7fff, 0xffff, 0x1234, 0x8000, 0x0001, 0x00f0, 0xabcd]);
    let [counts_low, counts_high] = halves([0, 1, 4, 15, 16, 17, 35, 0xffff]);
    let actual = [0, 1].map(|half| gen_narrow(low, high, counts_low, counts_high, half));
    assert_eq!(actual, halves("#,
            stringify!($expected),
            r#"));
}
"#
        )
    };
}

const NARROW_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(value: u64, counts: u64) -> u64;
}

fn packed(lanes: [u16; 4]) -> u64 {
    lanes
        .iter()
        .rev()
        .fold(0, |bits, &lane| bits << 16 | u64::from(lane))
}

fn main() {
    let value = packed([0x8001, 0xffff, 0x1234, 0x00f0]);
    let counts = packed([1, 20, 16, 0xffff]);
    let expected = packed([0x4000, 0x0fff, 0x1234, 0x0000]);
    assert_eq!(gen_narrow(value, counts), expected);
}
"#;

const LEFT: Case = Case {
    name: "lane-shift-left",
    params: 5,
    build: left_half,
    host: wide_host!([
        0x8001, 0xfffe, 0xfff0, 0x0000, 0x8000, 0x0002, 0x0780, 0x8000
    ]),
};

const ARITHMETIC: Case = Case {
    name: "lane-shift-arithmetic",
    params: 5,
    build: arithmetic_half,
    host: wide_host!([
        0x8001, 0x3fff, 0xffff, 0x0000, 0x8000, 0x0000, 0x001e, 0xffff
    ]),
};

const LOGICAL: Case = Case {
    name: "lane-shift-logical",
    params: 5,
    build: logical_half,
    host: wide_host!([
        0x8001, 0x3fff, 0x0fff, 0x0000, 0x8000, 0x0000, 0x001e, 0x0001
    ]),
};

const NARROW: Case = Case {
    name: "lane-shift-narrow",
    params: 2,
    build: narrow_logical,
    host: NARROW_HOST,
};

fn shifted(
    lowerer: &mut Lowerer<'_>,
    kind: ShiftKind,
    sign: LaneSign,
    [value, counts]: [Value; 2],
) -> Lowered<Value> {
    let operands = [registers(value)?, registers(counts)?];
    lowerer
        .shift_each_lane(kind, sign, operands)?
        .scalar(crate::lower::construct("arithmetic"))
}

/// Half `arguments[4]` of the `i16x8` made of `arguments[..2]`, each lane
/// shifted by the same lane of the one made of `arguments[2..4]`.
fn shifted_half(
    lowerer: &mut Lowerer<'_>,
    kind: ShiftKind,
    sign: LaneSign,
    arguments: &[Value],
) -> Lowered<Value> {
    const TYPE: Type = types::I16X8;
    let operands = [0, 2].map(|at| vector_of(lowerer, &arguments[at..], TYPE));
    let result = shifted(lowerer, kind, sign, operands)?;
    Ok(half_of(lowerer, result, arguments[4]))
}

fn left(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    shifted_half(lowerer, ShiftKind::Left, LaneSign::Signed, arguments)
}

fn arithmetic(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    shifted_half(lowerer, ShiftKind::Right, LaneSign::Signed, arguments)
}

fn logical(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    shifted_half(lowerer, ShiftKind::Right, LaneSign::Unsigned, arguments)
}

/// An `i16x4`, which is shifted through the scalar lanes of `per_register`.
fn narrow(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    let operands = [0, 1].map(|at| lowerer.retype(arguments[at], types::I16X4));
    shifted(lowerer, ShiftKind::Right, LaneSign::Unsigned, operands)
}

fn left_half(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, left)
}

fn arithmetic_half(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, arithmetic)
}

fn logical_half(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, logical)
}

fn narrow_logical(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, narrow)
}

#[test]
fn lanes_shift_left_by_their_own_counts() -> io::Result<()> {
    check(&LEFT)
}

#[test]
fn signed_lanes_shift_right_by_their_own_counts() -> io::Result<()> {
    check(&ARITHMETIC)
}

#[test]
fn unsigned_lanes_shift_right_by_their_own_counts() -> io::Result<()> {
    check(&LOGICAL)
}

#[test]
fn narrow_lanes_shift_by_their_own_counts() -> io::Result<()> {
    check(&NARROW)
}
