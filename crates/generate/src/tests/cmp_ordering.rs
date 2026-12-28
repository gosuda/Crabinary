use instance::abi::ArgAbi;
use instance::body::{BodyKind, Code};
use instance::layout::{Fields, Layout, LayoutId, Repr, Scalar, Variants};
use instance::mir::{BinaryOp, Operand, Rvalue, Statement, StatementKind};
use instance::terminator::TerminatorKind;
use instance::verify::verify;

use super::i128_abi::{second_raw, text_bytes};
use super::{LOC, block, object_bytes, options, place};
use crate::{CodeRecord, generate};

const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const BITS: [u16; 5] = [8, 16, 32, 64, 128];
const ORDERING: LayoutId = LayoutId(1);

fn integer_layout(bits: u16, signed: bool) -> Layout {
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

fn ordering_layout() -> Layout {
    Layout {
        size: 1,
        align: 1,
        repr: Repr::Scalar(Scalar::Int {
            bits: 8,
            signed: true,
        }),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn cmp_code(input: LayoutId) -> Code {
    let mut source = block(TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Binary {
                op: BinaryOp::Cmp,
                left: Operand::Copy(place(1)),
                right: Operand::Copy(place(2)),
            },
        },
    });
    Code {
        abi: instance::abi::AbiId(0),
        locals: vec![ORDERING, input, input],
        arg_count: 2,
        blocks: vec![source],
    }
}

fn cmp_record(
    triple: &str,
    bits: u16,
    signed: bool,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut raw = second_raw(triple);
    let input = LayoutId(0);
    raw.body.symbol = "cmp".to_owned();
    raw.body.kind = BodyKind::Function(cmp_code(input));
    raw.body.layouts.0[0] = integer_layout(bits, signed);
    raw.body.layouts.0.push(ordering_layout());
    let input_abi = ArgAbi {
        layout: input,
        mode: instance::abi::PassMode::Direct(instance::abi::Extension::None),
    };
    let ordering_abi = ArgAbi {
        layout: ORDERING,
        mode: instance::abi::PassMode::Direct(instance::abi::Extension::None),
    };
    raw.abis.0[0].args = vec![input_abi.clone(), input_abi];
    raw.abis.0[0].ret = ordering_abi;
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the comparison instance verifies");
    generate(body, abis, options())
}

fn count_sequence(bytes: &[u8], sequence: &[u8]) -> usize {
    bytes
        .windows(sequence.len())
        .filter(|window| *window == sequence)
        .count()
}

struct X86Setcc {
    position: usize,
    condition: u8,
    destination: u8,
}

struct X86Sub {
    position: usize,
    destination: u8,
    source: u8,
}

fn x86_rex(text: &[u8], position: usize) -> u8 {
    if position > 0 && matches!(text[position - 1], 0x40..=0x4f) {
        text[position - 1]
    } else {
        0
    }
}

fn x86_setccs(text: &[u8]) -> Vec<X86Setcc> {
    text.windows(3)
        .enumerate()
        .filter_map(|(position, window)| {
            if window[0] != 0x0f || !(0x90..=0x9f).contains(&window[1]) || window[2] & 0xc0 != 0xc0
            {
                return None;
            }
            let rex = x86_rex(text, position);
            Some(X86Setcc {
                position,
                condition: window[1],
                destination: (window[2] & 7) + u8::from(rex & 1 != 0) * 8,
            })
        })
        .collect()
}

fn x86_subs(text: &[u8]) -> Vec<X86Sub> {
    text.windows(2)
        .enumerate()
        .filter_map(|(position, window)| {
            if window[0] != 0x2b || window[1] & 0xc0 != 0xc0 {
                return None;
            }
            let rex = x86_rex(text, position);
            Some(X86Sub {
                position,
                destination: ((window[1] >> 3) & 7) + u8::from(rex & 4 != 0) * 8,
                source: (window[1] & 7) + u8::from(rex & 1 != 0) * 8,
            })
        })
        .collect()
}

fn x86_cmp_counts(text: &[u8]) -> [usize; 4] {
    let mut counts = [0; 4];
    for position in 0..text.len().saturating_sub(1) {
        if text[position + 1] & 0xc0 != 0xc0 {
            continue;
        }
        let rex = x86_rex(text, position);
        match text[position] {
            0x3a => counts[0] += 1,
            0x3b if position > 0 && text[position - 1] == 0x66 => counts[1] += 1,
            0x3b if rex & 8 == 0 => counts[2] += 1,
            0x3b => counts[3] += 1,
            _ => {}
        }
    }
    counts
}

fn x86_sbb_count(text: &[u8]) -> usize {
    text.windows(2)
        .filter(|window| window[0] == 0x1b && window[1] & 0xc0 == 0xc0)
        .count()
}

fn x86_compare_evidence(text: &[u8], bits: u16) -> bool {
    let counts = x86_cmp_counts(text);
    let index = match bits {
        8 => 0,
        16 => 1,
        32 => 2,
        64 | 128 => 3,
        _ => unreachable!("the test matrix uses only integer widths"),
    };
    counts[index] == 2 && (bits != 128 || x86_sbb_count(text) == 2)
}

fn check_x86_ordering(text: &[u8], bits: u16, signed: bool, triple: &str) {
    assert!(
        x86_compare_evidence(text, bits),
        "{triple} {bits}-bit comparison lacks width-specific compare evidence: {text:02x?}"
    );
    let comparisons = x86_setccs(text);
    assert_eq!(
        comparisons.len(),
        2,
        "{triple} {bits}-bit comparison does not have exactly two setcc instructions: {text:02x?}"
    );
    let greater = match (bits, signed) {
        (128, true) => 0x9c,
        (128, false) => 0x92,
        (_, true) => 0x9f,
        (_, false) => 0x97,
    };
    let less = if signed { 0x9c } else { 0x92 };
    let (greater_comparison, less_comparison) = if greater == less {
        (&comparisons[0], &comparisons[1])
    } else {
        let greater_comparison = comparisons
            .iter()
            .find(|comparison| comparison.condition == greater)
            .unwrap_or_else(|| panic!("{triple} {bits} lacks greater-than evidence: {text:02x?}"));
        let less_comparison = comparisons
            .iter()
            .find(|comparison| comparison.condition == less)
            .unwrap_or_else(|| panic!("{triple} {bits} lacks less-than evidence: {text:02x?}"));
        (greater_comparison, less_comparison)
    };
    let comparisons_end = greater_comparison.position.max(less_comparison.position);
    let sub = x86_subs(text)
        .into_iter()
        .find(|sub| sub.position > comparisons_end)
        .unwrap_or_else(|| {
            panic!("{triple} {bits}-bit comparison lacks boolean subtraction: {text:02x?}")
        });
    assert_eq!(
        (sub.destination, sub.source),
        (greater_comparison.destination, less_comparison.destination),
        "{triple} {bits}-bit comparison does not subtract less from greater: {text:02x?}"
    );
}

struct Aarch64Cset {
    position: usize,
    condition: u32,
    destination: u32,
}

struct Aarch64Sub {
    position: usize,
    minuend: u32,
    subtrahend: u32,
}

fn aarch64_csets(text: &[u8]) -> Vec<Aarch64Cset> {
    text.as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(index, chunk)| {
            let word = u32::from_le_bytes(*chunk);
            if word & 0xffff_0ff0 != 0x9a9f_07e0 {
                return None;
            }
            Some(Aarch64Cset {
                position: index * 4,
                condition: ((word >> 12) & 0xf) ^ 1,
                destination: word & 31,
            })
        })
        .collect()
}

fn aarch64_subs(text: &[u8]) -> Vec<Aarch64Sub> {
    text.as_chunks::<4>()
        .0
        .iter()
        .enumerate()
        .filter_map(|(index, chunk)| {
            let word = u32::from_le_bytes(*chunk);
            if word & 0xffe0_0000 != 0x4b00_0000 {
                return None;
            }
            Some(Aarch64Sub {
                position: index * 4,
                minuend: (word >> 5) & 31,
                subtrahend: (word >> 16) & 31,
            })
        })
        .collect()
}

fn aarch64_extension_count(text: &[u8], bits: u16, signed: bool) -> usize {
    let base = match (bits, signed) {
        (8, true) => 0x1300_1c00,
        (8, false) => 0x5300_1c00,
        (16, true) => 0x1300_3c00,
        (16, false) => 0x5300_3c00,
        _ => unreachable!("only narrow inputs use explicit extension"),
    };
    text.as_chunks::<4>()
        .0
        .iter()
        .filter(|chunk| u32::from_le_bytes(**chunk) & 0xffff_fc00 == base)
        .count()
}

fn aarch64_compare_evidence(text: &[u8], bits: u16, signed: bool) -> bool {
    match bits {
        8 | 16 => aarch64_extension_count(text, bits, signed) == 2,
        32 => count_sequence(text, &[0x1f, 0, 1, 0x6b]) == 2,
        64 => count_sequence(text, &[0x1f, 0, 1, 0xeb]) == 2,
        128 => {
            count_sequence(text, &[0x1f, 0, 2, 0xeb]) == 1
                && count_sequence(text, &[0x3f, 0, 3, 0xfa]) == 1
                && count_sequence(text, &[0x5f, 0, 0, 0xeb]) == 1
                && count_sequence(text, &[0x7f, 0, 1, 0xfa]) == 1
        }
        _ => unreachable!("the test matrix uses only integer widths"),
    }
}

fn check_aarch64_ordering(text: &[u8], bits: u16, signed: bool, triple: &str) {
    assert!(
        aarch64_compare_evidence(text, bits, signed),
        "{triple} {bits}-bit comparison lacks width-specific compare evidence: {text:02x?}"
    );
    let comparisons = aarch64_csets(text);
    assert_eq!(
        comparisons.len(),
        2,
        "{triple} {bits}-bit comparison does not have exactly two cset instructions: {text:02x?}"
    );
    let greater = match (bits, signed) {
        (128, true) => 11,
        (128, false) => 3,
        (_, true) => 12,
        (_, false) => 8,
    };
    let less = if signed { 11 } else { 3 };
    let (greater_comparison, less_comparison) = if greater == less {
        (&comparisons[0], &comparisons[1])
    } else {
        let greater_comparison = comparisons
            .iter()
            .find(|comparison| comparison.condition == greater)
            .unwrap_or_else(|| panic!("{triple} {bits} lacks greater-than evidence: {text:02x?}"));
        let less_comparison = comparisons
            .iter()
            .find(|comparison| comparison.condition == less)
            .unwrap_or_else(|| panic!("{triple} {bits} lacks less-than evidence: {text:02x?}"));
        (greater_comparison, less_comparison)
    };
    let comparisons_end = greater_comparison.position.max(less_comparison.position);
    let sub = aarch64_subs(text)
        .into_iter()
        .find(|sub| sub.position > comparisons_end)
        .unwrap_or_else(|| {
            panic!("{triple} {bits}-bit comparison lacks boolean subtraction: {text:02x?}")
        });
    assert_eq!(
        (sub.minuend, sub.subtrahend),
        (greater_comparison.destination, less_comparison.destination),
        "{triple} {bits}-bit comparison does not subtract less from greater: {text:02x?}"
    );
}

fn check_integer_cmp_ordering(triple: &str, bits: u16, signed: bool) {
    let record = cmp_record(triple, bits, signed).expect("comparison generation succeeds");
    let text = text_bytes(&object_bytes(&record));
    if triple.starts_with("x86_64") {
        check_x86_ordering(&text, bits, signed, triple);
    } else {
        check_aarch64_ordering(&text, bits, signed, triple);
    }
}

fn check_integer_cmp_orderings() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        for bits in BITS {
            check_integer_cmp_ordering(triple, bits, true);
            check_integer_cmp_ordering(triple, bits, false);
        }
    }
}

#[test]
fn integer_cmp_orderings_use_less_equal_greater() {
    check_integer_cmp_orderings();
}
