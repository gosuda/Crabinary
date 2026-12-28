//! Volatile accesses of every value shape, linked into a Rust host and run.

use std::io;
use std::sync::LazyLock;

use cranelift_codegen::ir::{InstBuilder, Value, types};
use cranelift_codegen::isa::TargetFrontendConfig;
use cranelift_frontend::FunctionBuilder;
use instance::body::{Body, Code};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants};
use instance::mir::{LocalId, Operand, Place};

use super::{Case, Lowered, Lowerer, check, empty_body, lowered, unsupported};
use crate::abi::{CallSignature, Passing};
use crate::lower::terminator::CallSite;
use crate::lower::{pointer, temporary_memory_address};

const VECTOR_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(a: u64, b: u64, c: u64, d: u64, quarter: u64) -> u64;
}

fn main() {
    let [a, b, c, d] = [
        0x8786_8584_8382_8180,
        0x9796_9594_9392_9190,
        0xa7a6_a5a4_a3a2_a1a0,
        0xb7b6_b5b4_b3b2_b1b0,
    ];
    let quarters = [0, 1, 2, 3].map(|quarter| gen_narrow(a, b, c, d, quarter).to_le_bytes());
    let expected = [
        0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x90, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96,
        0x97, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7, 0xb0, 0xb1, 0xb2, 0xb3, 0xb4, 0xb5,
        0xb6, 0xb7,
    ];
    assert_eq!(quarters.concat(), expected);
}
"#;

const INTEGER_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(low: u64, high: u64, half: u64) -> u64;
}

fn main() {
    let [low, high] =
        [0, 1].map(|half| gen_narrow(0x8786_8584_8382_8180, 0x9796_9594_9392_9190, half));
    let value = (u128::from(high) << 64 | u128::from(low)).cast_signed();
    let expected = 0x9796_9594_9392_9190_8786_8584_8382_8180_u128.cast_signed();
    assert_eq!(value, expected);
}
"#;

const PAIR_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(first: u64, second: u64, word: u64) -> u64;
}

fn main() {
    let words =
        [0, 1].map(|word| gen_narrow(0x8786_8584_8382_8180, 0x9796_9594_9392_9190, word));
    assert_eq!(words, [0xeeee_eeee_8382_8180, 0x9796_9594_9392_9190]);
}
"#;

const MEMORY_HOST: &str = r#"
unsafe extern "C" {
    safe fn gen_narrow(a: u64, b: u64, c: u64, word: u64) -> u64;
}

fn main() {
    let [a, b, c] = [
        0x8786_8584_8382_8180,
        0x9796_9594_9392_9190,
        0xa7a6_a5a4_a3a2_a1a0,
    ];
    let words = [0, 1, 2].map(|word| gen_narrow(a, b, c, word).to_le_bytes());
    let expected = [
        0x80, 0x81, 0x82, 0x83, 0x84, 0x85, 0x86, 0x87, 0x90, 0x91, 0x92, 0x93, 0x94, 0x95, 0x96,
        0x97, 0xa0, 0xa1, 0xa2, 0xa3, 0xa4, 0xa5, 0xa6, 0xa7,
    ];
    assert_eq!(words.concat(), expected);
}
"#;

const VECTOR_ROUND_TRIP: Case = Case {
    name: "volatile-vector-round-trip",
    params: 5,
    build: vector_round_trip_quarter,
    host: VECTOR_HOST,
};

const INTEGER_ROUND_TRIP: Case = Case {
    name: "volatile-integer-round-trip",
    params: 3,
    build: integer_round_trip_half,
    host: INTEGER_HOST,
};

const PAIR_ROUND_TRIP: Case = Case {
    name: "volatile-pair-round-trip",
    params: 3,
    build: pair_round_trip_word,
    host: PAIR_HOST,
};

const MEMORY_ROUND_TRIP: Case = Case {
    name: "volatile-memory-round-trip",
    params: 4,
    build: memory_round_trip_word,
    host: MEMORY_HOST,
};

const POINTER_LAYOUT: LayoutId = LayoutId(0);
const VECTOR_LAYOUT: LayoutId = LayoutId(1);
const INTEGER_LAYOUT: LayoutId = LayoutId(2);
const PAIR_LAYOUT: LayoutId = LayoutId(3);
const MEMORY_LAYOUT: LayoutId = LayoutId(4);
const UNIT_LAYOUT: LayoutId = LayoutId(5);

const VECTOR_LOCAL: u32 = 2;
const INTEGER_LOCAL: u32 = 3;
const PAIR_LOCAL: u32 = 4;
const MEMORY_LOCAL: u32 = 5;
const UNIT_LOCAL: u32 = 6;

const UNTOUCHED: u64 = 0xeeee_eeee_eeee_eeee;

static TWO_POINTERS_AND_VALUES: LazyLock<(Body, Code)> = LazyLock::new(volatile_body);

fn layout(size: u64, align: u64, repr: Repr) -> Layout {
    Layout {
        size,
        align,
        repr,
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn integer(bits: u16) -> Scalar {
    Scalar::Int {
        bits,
        signed: false,
    }
}

fn volatile_body() -> (Body, Code) {
    let (mut body, mut code) = empty_body();
    let vector = Repr::Vector {
        element: integer(8),
        count: 32,
    };
    body.layouts = LayoutTable(vec![
        layout(8, 8, Repr::Scalar(Scalar::Pointer)),
        layout(32, 32, vector),
        layout(16, 16, Repr::Scalar(integer(128))),
        layout(16, 8, Repr::ScalarPair(integer(32), integer(64))),
        layout(24, 8, Repr::Memory(Tail::Sized)),
        layout(0, 1, Repr::Memory(Tail::Sized)),
    ]);
    code.locals = vec![
        POINTER_LAYOUT,
        POINTER_LAYOUT,
        VECTOR_LAYOUT,
        INTEGER_LAYOUT,
        PAIR_LAYOUT,
        MEMORY_LAYOUT,
        UNIT_LAYOUT,
    ];
    (body, code)
}

fn place(local: u32) -> Place {
    Place {
        local: LocalId(local),
        projection: Vec::new(),
    }
}

fn intrinsic(lowerer: &mut Lowerer<'_>, name: &str, dest: u32, args: &[Operand]) -> Lowered<()> {
    let site = CallSite {
        args,
        destination: &place(dest),
        target: None,
    };
    pointer::call(lowerer, name, &site)
}

fn source_and_marked_slots(
    lowerer: &mut Lowerer<'_>,
    size: u64,
    words: &[Value],
) -> Lowered<[Value; 2]> {
    let source = temporary_memory_address(lowerer, size, 16)?;
    let destination = temporary_memory_address(lowerer, size, 16)?;
    let untouched = lowerer
        .builder
        .ins()
        .iconst(types::I64, UNTOUCHED.cast_signed());
    for (offset, &word) in (0..).step_by(8).zip(words) {
        lowerer.store_mem(untouched, destination, offset);
        lowerer.store_mem(word, source, offset);
    }
    Ok([source, destination])
}

fn pointer_and_value_locals(lowerer: &mut Lowerer<'_>, slots: [Value; 2]) -> Lowered<()> {
    let signature = CallSignature {
        signature: lowerer.builder.func.signature.clone(),
        args: Vec::new(),
        ret: Passing::Ignore,
        vector_registers: None,
    };
    lowerer.declare_locals(&signature, &mut Vec::new())?;
    lowerer.define_local(0, slots[0], types::I64)?;
    lowerer.define_local(1, slots[1], types::I64)
}

fn volatile_copy(lowerer: &mut Lowerer<'_>, words: &[Value], through: u32) -> Lowered<Value> {
    lowerer.body = &TWO_POINTERS_AND_VALUES.0;
    lowerer.code = &TWO_POINTERS_AND_VALUES.1;
    let id = lowerer
        .code
        .local(LocalId(through))
        .ok_or_else(unsupported)?;
    let size = lowerer.layout_of(id)?.size;
    let slots = source_and_marked_slots(lowerer, size, words)?;
    pointer_and_value_locals(lowerer, slots)?;
    intrinsic(
        lowerer,
        "volatile_load",
        through,
        &[Operand::Copy(place(0))],
    )?;
    intrinsic(
        lowerer,
        "volatile_store",
        UNIT_LOCAL,
        &[Operand::Copy(place(1)), Operand::Copy(place(through))],
    )?;
    Ok(slots[1])
}

fn word_at(lowerer: &mut Lowerer<'_>, slot: Value, index: Value) -> Value {
    let offset = lowerer.builder.ins().ishl_imm_u(index, 3);
    let at = lowerer.builder.ins().iadd(slot, offset);
    lowerer.load_mem(types::I64, at, 0)
}

fn quarter_after_volatile_copy(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    let destination = volatile_copy(lowerer, &arguments[..4], VECTOR_LOCAL)?;
    Ok(word_at(lowerer, destination, arguments[4]))
}

fn half_after_volatile_copy(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    let destination = volatile_copy(lowerer, &arguments[..2], INTEGER_LOCAL)?;
    Ok(word_at(lowerer, destination, arguments[2]))
}

fn pair_word_after_volatile_copy(lowerer: &mut Lowerer<'_>, arguments: &[Value]) -> Lowered<Value> {
    let destination = volatile_copy(lowerer, &arguments[..2], PAIR_LOCAL)?;
    Ok(word_at(lowerer, destination, arguments[2]))
}

fn memory_word_after_volatile_copy(
    lowerer: &mut Lowerer<'_>,
    arguments: &[Value],
) -> Lowered<Value> {
    let destination = volatile_copy(lowerer, &arguments[..3], MEMORY_LOCAL)?;
    Ok(word_at(lowerer, destination, arguments[3]))
}

fn vector_round_trip_quarter(
    builder: FunctionBuilder<'_>,
    config: TargetFrontendConfig,
) -> Lowered<()> {
    lowered(builder, config, quarter_after_volatile_copy)
}

fn integer_round_trip_half(
    builder: FunctionBuilder<'_>,
    config: TargetFrontendConfig,
) -> Lowered<()> {
    lowered(builder, config, half_after_volatile_copy)
}

fn pair_round_trip_word(builder: FunctionBuilder<'_>, config: TargetFrontendConfig) -> Lowered<()> {
    lowered(builder, config, pair_word_after_volatile_copy)
}

fn memory_round_trip_word(
    builder: FunctionBuilder<'_>,
    config: TargetFrontendConfig,
) -> Lowered<()> {
    lowered(builder, config, memory_word_after_volatile_copy)
}

#[test]
fn volatile_load_and_store_carry_all_32_bytes() -> io::Result<()> {
    check(&VECTOR_ROUND_TRIP)
}

#[test]
fn volatile_load_and_store_carry_an_exact_i128() -> io::Result<()> {
    check(&INTEGER_ROUND_TRIP)
}

#[test]
fn volatile_load_and_store_carry_both_parts_of_a_pair() -> io::Result<()> {
    check(&PAIR_ROUND_TRIP)
}

#[test]
fn volatile_load_and_store_carry_a_memory_value() -> io::Result<()> {
    check(&MEMORY_ROUND_TRIP)
}
