use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{BodyKind, Code};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use instance::mir::{CastKind, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use instance::verify::verify;

use super::i128_abi::{second_raw, text_bytes};
use super::{LOC, block, object_bytes, options, place};
use crate::{CodeRecord, generate};

const FLOAT: LayoutId = LayoutId(0);
const INT: LayoutId = LayoutId(1);
const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn float_layout(bits: u16) -> Layout {
    Layout {
        size: u64::from(bits / 8),
        align: u64::from(bits / 8),
        repr: Repr::Scalar(Scalar::Float { bits }),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn int_layout(bits: u16, signed: bool) -> Layout {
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

fn direct(layout: LayoutId) -> ArgAbi {
    ArgAbi {
        layout,
        mode: PassMode::Direct(Extension::None),
    }
}

fn cast_code() -> Code {
    let mut source = block(TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Cast {
                kind: CastKind::FloatToInt,
                operand: Operand::Copy(place(1)),
                layout: INT,
            },
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![INT, FLOAT],
        arg_count: 1,
        blocks: vec![source],
    }
}

fn cast_raw(triple: &str, int_bits: u16, signed: bool, float_bits: u16) -> RawInstance {
    let mut raw = second_raw(triple);
    raw.body.symbol = "floatcast".to_owned();
    raw.body.kind = BodyKind::Function(cast_code());
    raw.body.layouts = LayoutTable(vec![float_layout(float_bits), int_layout(int_bits, signed)]);
    raw.abis = AbiRecords(vec![AbiRecord {
        convention: Convention::Rust,
        args: vec![direct(FLOAT)],
        ret: direct(INT),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    }]);
    raw
}

fn cast_record(
    triple: &str,
    int_bits: u16,
    signed: bool,
    float_bits: u16,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = cast_raw(triple, int_bits, signed, float_bits);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the narrow float cast instance verifies");
    generate(body, abis, options())
}

fn count_sequence(bytes: &[u8], sequence: &[u8]) -> usize {
    bytes
        .windows(sequence.len())
        .filter(|window| *window == sequence)
        .count()
}

fn x86_conversion_sequence(float_bits: u16) -> &'static [u8] {
    match float_bits {
        32 => b"\xf3\x0f\x2c\xc0",
        64 => b"\xf2\x0f\x2c\xc0",
        _ => unreachable!("the test matrix uses only scalar float widths"),
    }
}

fn x86_unordered_sequence(float_bits: u16) -> &'static [u8] {
    match float_bits {
        32 => b"\x0f\x2e\xc0",
        64 => b"\x66\x0f\x2e\xc0",
        _ => unreachable!("the test matrix uses only scalar float widths"),
    }
}

fn x86_bound_sequences(
    int_bits: u16,
    signed: bool,
) -> (&'static [u8], &'static [u8], &'static [u8], &'static [u8]) {
    match (int_bits, signed) {
        (8, true) => (
            b"\xbf\x7f\x00\x00\x00",
            b"\x83\xf8\x7f",
            b"\xb9\x80\xff\xff\xff",
            b"\x83\xf8\x80",
        ),
        (8, false) => (
            b"\xbf\xff\x00\x00\x00",
            b"\x3d\xff\x00\x00\x00",
            b"\x33\xc9",
            b"\x83\xf8\x00",
        ),
        (16, true) => (
            b"\xbf\xff\x7f\x00\x00",
            b"\x3d\xff\x7f\x00\x00",
            b"\xb9\x00\x80\xff\xff",
            b"\x3d\x00\x80\xff\xff",
        ),
        (16, false) => (
            b"\xbf\xff\xff\x00\x00",
            b"\x3d\xff\xff\x00\x00",
            b"\x33\xc9",
            b"\x83\xf8\x00",
        ),
        _ => unreachable!("the test matrix uses only narrow integer widths"),
    }
}

fn check_x86_narrow_float_cast(
    text: &[u8],
    int_bits: u16,
    signed: bool,
    float_bits: u16,
    triple: &str,
) {
    let (max_load, max_compare, min_load, min_compare) = x86_bound_sequences(int_bits, signed);
    let required = [
        x86_conversion_sequence(float_bits),
        x86_unordered_sequence(float_bits),
        b"\x33\xc0",
        max_load,
        max_compare,
        min_load,
        min_compare,
        b"\x0f\x4f\xc7",
        b"\x0f\x4c\xc1",
    ];
    for sequence in required {
        assert_eq!(
            count_sequence(text, sequence),
            1,
            "{triple} f{float_bits} to {int_bits}-bit integer lacks required saturation evidence {sequence:02x?}: {text:02x?}"
        );
    }
}

fn aarch64_conversion_sequence(float_bits: u16, signed: bool) -> [u8; 4] {
    let kind = match (float_bits, signed) {
        (32, true) => 0x38,
        (32, false) => 0x39,
        (64, true) => 0x78,
        (64, false) => 0x79,
        _ => unreachable!("the test matrix uses only scalar float widths"),
    };
    [3, 0, kind, 0x1e]
}

fn aarch64_max_sequence(int_bits: u16, signed: bool) -> [u8; 4] {
    match (int_bits, signed) {
        (8, true) => [0xe5, 0x0f, 0x80, 0x52],
        (8, false) => [0xe5, 0x1f, 0x80, 0x52],
        (16, true) => [0xe5, 0xff, 0x8f, 0x52],
        (16, false) => [0xe5, 0xff, 0x9f, 0x52],
        _ => unreachable!("the test matrix uses only narrow integer widths"),
    }
}

fn check_aarch64_narrow_float_cast(
    text: &[u8],
    int_bits: u16,
    signed: bool,
    float_bits: u16,
    triple: &str,
) {
    let conversion = aarch64_conversion_sequence(float_bits, signed);
    let maximum = aarch64_max_sequence(int_bits, signed);
    for sequence in [conversion, maximum, [0x7f, 0, 5, 0x6b]] {
        assert_eq!(
            count_sequence(text, &sequence),
            1,
            "{triple} f{float_bits} to {int_bits}-bit integer lacks required saturation evidence {sequence:02x?}: {text:02x?}"
        );
    }
    if signed {
        let minimum = if int_bits == 8 {
            [0xe7, 0x0f, 0x80, 0x12]
        } else {
            [0xe7, 0xff, 0x8f, 0x12]
        };
        for sequence in [
            minimum,
            [0xaa, 0xc0, 0x83, 0x9a],
            [0x5f, 1, 7, 0x6b],
            [0xe0, 0xb0, 0x8a, 0x9a],
        ] {
            assert_eq!(
                count_sequence(text, &sequence),
                1,
                "{triple} f{float_bits} to signed {int_bits}-bit integer lacks signed clamp evidence {sequence:02x?}: {text:02x?}"
            );
        }
    } else {
        assert_eq!(
            count_sequence(text, &[0xa0, 0x80, 0x83, 0x9a]),
            1,
            "{triple} f{float_bits} to unsigned {int_bits}-bit integer lacks unsigned clamp evidence: {text:02x?}"
        );
    }
}

fn check_narrow_float_cast(triple: &str, int_bits: u16, signed: bool, float_bits: u16) {
    let record = cast_record(triple, int_bits, signed, float_bits)
        .expect("narrow float-to-integer cast generation succeeds");
    let text = text_bytes(&object_bytes(&record));
    if triple.starts_with("x86_64") {
        check_x86_narrow_float_cast(&text, int_bits, signed, float_bits, triple);
    } else {
        check_aarch64_narrow_float_cast(&text, int_bits, signed, float_bits, triple);
    }
}

fn check_narrow_width(triple: &str, int_bits: u16) {
    for float_bits in [32, 64] {
        check_narrow_float_cast(triple, int_bits, true, float_bits);
        check_narrow_float_cast(triple, int_bits, false, float_bits);
    }
}

fn check_narrow_triple(triple: &str) {
    for int_bits in [8, 16] {
        check_narrow_width(triple, int_bits);
    }
}

fn check_narrow_float_casts() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        check_narrow_triple(triple);
    }
}

#[test]
fn narrow_float_casts_saturate_to_the_target_width() {
    check_narrow_float_casts();
}
