use instance::body::BodyKind;
use instance::mir::{BinaryOp, Operand, Rvalue, Statement, StatementKind};
use instance::terminator::TerminatorKind;
use instance::verify::verify;

use super::i128_abi::{position, relocation_names, second_raw, text_bytes};
use super::{LOC, block, object_bytes, options, place};
use crate::{CodeRecord, generate};
use instance::body::Code;

const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn division_code(op: BinaryOp) -> Code {
    let mut source = block(TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Binary {
                op,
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

fn division_raw(triple: &str, signed: bool, op: BinaryOp) -> instance::record::RawInstance {
    let mut raw = second_raw(triple);
    raw.body.symbol = "division".to_owned();
    raw.body.kind = BodyKind::Function(division_code(op));
    if signed {
        raw.body.layouts.0[0] = instance::layout::Layout {
            repr: instance::layout::Repr::Scalar(instance::layout::Scalar::Int {
                bits: 128,
                signed: true,
            }),
            ..raw.body.layouts.0[0].clone()
        };
    }
    raw
}

fn division_record(
    triple: &str,
    signed: bool,
    op: BinaryOp,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = division_raw(triple, signed, op);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the i128 division instance verifies");
    generate(body, abis, options())
}

fn has_x86_branch(text: &[u8], opcode: u8) -> bool {
    text.windows(2).any(|window| window == [0x0f, opcode])
}

fn has_aarch64_conditional_branch(text: &[u8], condition: u32) -> bool {
    text.as_chunks::<4>().0.iter().any(|chunk| {
        let word = u32::from_le_bytes(*chunk);
        word & 0xff00_001f == 0x5400_0000 | condition
    })
}

fn has_conditional_zero_branch(triple: &str, text: &[u8]) -> bool {
    if triple.starts_with("x86_64") {
        has_x86_branch(text, 0x84)
    } else {
        has_aarch64_conditional_branch(text, 0)
    }
}

fn has_conditional_overflow_branch(triple: &str, text: &[u8]) -> bool {
    if triple.starts_with("x86_64") {
        has_x86_branch(text, 0x85)
    } else {
        has_aarch64_conditional_branch(text, 1)
    }
}

fn prefixed_offset(text: &[u8], prefix: &[u8]) -> Option<u8> {
    text.windows(prefix.len() + 1)
        .find(|window| window[..prefix.len()] == *prefix)
        .map(|window| window[prefix.len()])
}

fn has_stack_store(text: &[u8], offset: u8, rex: u8, modrm: &[u8]) -> bool {
    modrm.iter().any(|modrm| {
        text.windows(5)
            .any(|window| window == [rex, 0x89, *modrm, 0x24, offset])
    })
}

fn check_division_relocation(triple: &str, signed: bool, op: BinaryOp, base_symbol: &str) {
    let record = division_record(triple, signed, op).unwrap_or_else(|capability| {
        panic!("{triple} does not lower the i128 division operation: {capability:?}")
    });
    let names = relocation_names(&object_bytes(&record));
    let expected = if triple.contains("apple") {
        format!("_{base_symbol}")
    } else {
        base_symbol.to_owned()
    };
    assert!(
        names.iter().any(|name| name == &expected),
        "{triple} does not emit the rustc compiler-rt division call: {names:?}"
    );
    assert!(
        names
            .iter()
            .all(|name| name == &expected || name == &format!(".refptr.{expected}")),
        "{triple} emits an unexpected division relocation: {names:?}"
    );
}

fn check_zero_division_trap(triple: &str) {
    let record =
        division_record(triple, false, BinaryOp::Div).expect("i128 division generation succeeds");
    let text = text_bytes(&object_bytes(&record));
    let trap = if triple.starts_with("x86_64") {
        text.windows(2).any(|window| window == [0x0f, 0x0b])
    } else {
        text.windows(4).any(|window| window == [0x1f, 0xc1, 0, 0])
    };
    assert!(
        trap,
        "{triple} lacks a division-by-zero trap instruction: {text:02x?}"
    );
    assert!(
        has_conditional_zero_branch(triple, &text),
        "{triple} does not branch to the trap when the divisor is zero: {text:02x?}"
    );
}

fn check_signed_division_overflow_trap() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        let division = division_record(triple, true, BinaryOp::Div)
            .expect("signed i128 division generation succeeds");
        let division_text = text_bytes(&object_bytes(&division));
        let remainder = division_record(triple, true, BinaryOp::Rem)
            .expect("signed i128 remainder generation succeeds");
        let remainder_text = text_bytes(&object_bytes(&remainder));
        let division_min = position(&division_text, &[0, 0, 0, 0, 0, 0, 0, 0x80]);
        let remainder_min = position(&remainder_text, &[0, 0, 0, 0, 0, 0, 0, 0x80]);
        if triple.starts_with("x86_64") {
            assert!(
                division_min.is_some(),
                "{triple} signed division lacks the minimum dividend comparison: {division_text:02x?}"
            );
            assert!(
                remainder_min.is_some(),
                "{triple} signed remainder lacks the minimum dividend comparison: {remainder_text:02x?}"
            );
        }
        assert!(
            has_conditional_overflow_branch(triple, &division_text),
            "{triple} signed division does not branch on quotient overflow: {division_text:02x?}"
        );
        assert!(
            has_conditional_overflow_branch(triple, &remainder_text),
            "{triple} signed remainder does not branch on quotient overflow: {remainder_text:02x?}"
        );
    }
}

fn check_windows_x86_64_indirect_arguments_and_vector_result() {
    let record = division_record(X86_64_WINDOWS, false, BinaryOp::Div)
        .expect("Windows x86-64 i128 division generation succeeds");
    let text = text_bytes(&object_bytes(&record));
    let dividend = prefixed_offset(&text, &[0x48, 0x8d, 0x4c, 0x24])
        .expect("Windows does not pass the dividend object address in rcx");
    let divisor = prefixed_offset(&text, &[0x48, 0x8d, 0x54, 0x24])
        .expect("Windows does not pass the divisor object address in rdx");
    assert_ne!(
        dividend, divisor,
        "Windows passes the same object for both division inputs: {text:02x?}"
    );
    assert!(
        has_stack_store(&text, dividend, 0x48, &[0x44, 0x5c, 0x7c]),
        "Windows does not store the dividend low half in the rcx object: {text:02x?}"
    );
    assert!(
        has_stack_store(&text, dividend + 8, 0x48, &[0x54]),
        "Windows does not store the dividend high half in the rcx object: {text:02x?}"
    );
    assert!(
        has_stack_store(&text, divisor, 0x4c, &[0x44]),
        "Windows does not store the divisor low half in the rdx object: {text:02x?}"
    );
    assert!(
        has_stack_store(&text, divisor + 8, 0x4c, &[0x4c]),
        "Windows does not store the divisor high half in the rdx object: {text:02x?}"
    );
    assert!(
        position(&text, &[0x66, 0x48, 0x0f, 0x7e, 0xc0]).is_some(),
        "Windows does not move the low vector-result half into rax: {text:02x?}"
    );
    assert!(
        position(&text, &[0x66, 0x48, 0x0f, 0x7e, 0xc2]).is_some(),
        "Windows does not move the high vector-result half into rdx: {text:02x?}"
    );
}

fn check_i128_division_uses_compiler_rt_operations() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        check_division_relocation(triple, true, BinaryOp::Div, "__divti3");
        check_division_relocation(triple, true, BinaryOp::Rem, "__modti3");
        check_division_relocation(triple, false, BinaryOp::Div, "__udivti3");
        check_division_relocation(triple, false, BinaryOp::Rem, "__umodti3");
        check_zero_division_trap(triple);
    }
    check_signed_division_overflow_trap();
    check_windows_x86_64_indirect_arguments_and_vector_result();
}

#[test]
fn i128_division_uses_compiler_rt_operations() {
    check_i128_division_uses_compiler_rt_operations();
}
