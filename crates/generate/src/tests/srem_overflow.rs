use instance::body::{BodyKind, Code};
use instance::layout::{Fields, Layout, Repr, Scalar, Variants};
use instance::mir::{BinaryOp, Operand, Rvalue, Statement, StatementKind};
use instance::terminator::TerminatorKind;
use instance::verify::verify;

use super::i128_abi::{position, second_raw, text_bytes};
use super::{LOC, block, object_bytes, options, place};
use crate::{CodeRecord, generate};

const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const BITS: [u16; 4] = [8, 16, 32, 64];

fn narrow_layout(bits: u16, signed: bool) -> Layout {
    Layout {
        size: u64::from(bits / 8),
        align: u64::from(bits / 8),
        repr: Repr::Scalar(Scalar::Int { bits, signed }),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn remainder_code() -> Code {
    let mut source = block(TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Binary {
                op: BinaryOp::Rem,
                left: Operand::Copy(place(1)),
                right: Operand::Copy(place(2)),
            },
        },
    });
    Code {
        abi: instance::abi::AbiId(0),
        locals: vec![super::i128_abi::I128; 3],
        arg_count: 2,
        blocks: vec![source],
    }
}

fn remainder_record(
    triple: &str,
    bits: u16,
    signed: bool,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut raw = second_raw(triple);
    raw.body.symbol = "remainder".to_owned();
    raw.body.kind = BodyKind::Function(remainder_code());
    raw.body.layouts.0[0] = narrow_layout(bits, signed);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the narrow remainder instance verifies");
    generate(body, abis, options())
}

fn count_sequence(bytes: &[u8], sequence: &[u8]) -> usize {
    bytes
        .windows(sequence.len())
        .filter(|window| *window == sequence)
        .count()
}

fn trap_count(triple: &str, text: &[u8]) -> usize {
    if triple.starts_with("x86_64") {
        count_sequence(text, &[0x0f, 0x0b])
    } else {
        count_sequence(text, &[0x1f, 0xc1, 0, 0])
    }
}

fn aarch64_conditional_branches(text: &[u8], condition: u32) -> usize {
    text.as_chunks::<4>()
        .0
        .iter()
        .filter(|chunk| {
            let word = u32::from_le_bytes(**chunk);
            word & 0xff00_001f == 0x5400_0000 | condition
        })
        .count()
}

fn x86_negative_one_cmps(text: &[u8], bits: u16) -> usize {
    match bits {
        8 => text
            .windows(4)
            .filter(|window| window[0] == 0x40 && window[1] == 0x80 && window[3] == 0xff)
            .count(),
        16 => text
            .windows(4)
            .filter(|window| window[0] == 0x66 && window[1] == 0x83 && window[3] == 0xff)
            .count(),
        32 => text
            .windows(3)
            .filter(|window| window[0] == 0x83 && window[2] == 0xff)
            .count(),
        64 => text
            .windows(4)
            .filter(|window| window[0] == 0x48 && window[1] == 0x83 && window[3] == 0xff)
            .count(),
        _ => unreachable!("the test matrix uses only 8/16/32/64-bit integers"),
    }
}

fn aarch64_negative_one_evidence(bits: u16) -> &'static [u8] {
    match bits {
        8 => &[0x9f, 0xfd, 0x03, 0x71],
        16 => &[0xed, 0xff, 0x9f, 0x52],
        32 => &[0x0a, 0x00, 0x80, 0x12],
        64 => &[0x0a, 0x00, 0x80, 0x92],
        _ => unreachable!("the test matrix uses only 8/16/32/64-bit integers"),
    }
}

fn x86_minimum_cmps(text: &[u8], bits: u16) -> usize {
    match bits {
        8 => text
            .windows(4)
            .filter(|window| window[0] == 0x40 && window[1] == 0x80 && window[3] == 0x80)
            .count(),
        16 => text
            .windows(5)
            .filter(|window| {
                window[0] == 0x66 && window[1] == 0x81 && window[3] == 0 && window[4] == 0x80
            })
            .count(),
        32 => text
            .windows(6)
            .filter(|window| {
                window[0] == 0x81
                    && window[2] == 0
                    && window[3] == 0
                    && window[4] == 0
                    && window[5] == 0x80
            })
            .count(),
        64 => count_sequence(text, &[0, 0, 0, 0, 0, 0, 0, 0x80]),
        _ => unreachable!("the test matrix uses only 8/16/32/64-bit integers"),
    }
}

fn check_signed_remainder_overflow_trap(triple: &str, bits: u16) {
    let signed =
        remainder_record(triple, bits, true).expect("signed remainder generation succeeds");
    let signed_text = text_bytes(&object_bytes(&signed));
    let signed_traps = if triple.starts_with("x86_64") { 1 } else { 2 };
    assert_eq!(
        trap_count(triple, &signed_text),
        signed_traps,
        "{triple} signed {bits}-bit remainder lacks the explicit overflow trap: {signed_text:02x?}"
    );
    if triple.starts_with("x86_64") {
        assert!(
            x86_minimum_cmps(&signed_text, bits) >= 1,
            "{triple} signed {bits}-bit remainder lacks the minimum dividend comparison: {signed_text:02x?}"
        );
        assert!(
            count_sequence(&signed_text, &[0x0f, 0x85]) >= 2,
            "{triple} signed {bits}-bit remainder does not branch not-zero to the overflow trap: {signed_text:02x?}"
        );
        assert!(
            x86_negative_one_cmps(&signed_text, bits) >= 2,
            "{triple} signed {bits}-bit remainder lacks the guard's negative-one divisor comparison: {signed_text:02x?}"
        );
    } else {
        assert!(
            aarch64_conditional_branches(&signed_text, 1) >= 1,
            "{triple} signed {bits}-bit remainder does not branch not-equal to the overflow trap: {signed_text:02x?}"
        );
        let negative_one = aarch64_negative_one_evidence(bits);
        assert!(
            position(&signed_text, negative_one).is_some(),
            "{triple} signed {bits}-bit remainder lacks the negative-one divisor bits {negative_one:02x?}: {signed_text:02x?}"
        );
    }

    let unsigned =
        remainder_record(triple, bits, false).expect("unsigned remainder generation succeeds");
    let unsigned_text = text_bytes(&object_bytes(&unsigned));
    let unsigned_traps = usize::from(!triple.starts_with("x86_64"));
    assert_eq!(
        trap_count(triple, &unsigned_text),
        unsigned_traps,
        "{triple} unsigned {bits}-bit remainder must not add a signed-overflow trap: {unsigned_text:02x?}"
    );
    let unsigned_branches = if triple.starts_with("x86_64") {
        count_sequence(&unsigned_text, &[0x0f, 0x85]) + x86_negative_one_cmps(&unsigned_text, bits)
    } else {
        aarch64_conditional_branches(&unsigned_text, 0)
            + aarch64_conditional_branches(&unsigned_text, 1)
            + count_sequence(&unsigned_text, aarch64_negative_one_evidence(bits))
    };
    assert_eq!(
        unsigned_branches, 0,
        "{triple} unsigned {bits}-bit remainder must not add a signed-overflow branch: {unsigned_text:02x?}"
    );
}

fn check_narrow_signed_remainder_overflow_traps() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        for bits in BITS {
            check_signed_remainder_overflow_trap(triple, bits);
        }
    }
}

#[test]
fn narrow_signed_remainder_overflow_traps() {
    check_narrow_signed_remainder_overflow_traps();
}
