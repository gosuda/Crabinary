use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{BodyKind, Code};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use instance::mir::{CastKind, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use instance::verify::verify;
use object::read::{ObjectSection, RelocationTarget};
use object::{Object, ObjectSymbol as _};

use super::i128_abi::{has_sequence, position, second_raw, text_bytes};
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

fn int_layout(signed: bool) -> Layout {
    Layout {
        size: 16,
        align: 16,
        repr: Repr::Scalar(Scalar::Int { bits: 128, signed }),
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
                kind: CastKind::IntToFloat,
                operand: Operand::Copy(place(1)),
                layout: FLOAT,
            },
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![FLOAT, INT],
        arg_count: 1,
        blocks: vec![source],
    }
}

fn cast_raw(triple: &str, signed: bool, float_bits: u16) -> RawInstance {
    let mut raw = second_raw(triple);
    raw.body.symbol = "cast".to_owned();
    raw.body.kind = BodyKind::Function(cast_code());
    raw.body.layouts = LayoutTable(vec![float_layout(float_bits), int_layout(signed)]);
    raw.abis = AbiRecords(vec![AbiRecord {
        convention: Convention::Rust,
        args: vec![direct(INT)],
        ret: direct(FLOAT),
        variadic: false,
        fixed_count: 1,
        can_unwind: false,
    }]);
    raw
}

fn cast_record(
    triple: &str,
    signed: bool,
    float_bits: u16,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = cast_raw(triple, signed, float_bits);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the i128 cast instance verifies");
    generate(body, abis, options())
}

fn relocation_names(bytes: &[u8]) -> Vec<String> {
    let object = object::File::parse(bytes).expect("the i128 cast object parses");
    object
        .sections()
        .flat_map(|section| section.relocations())
        .map(|(_, relocation)| {
            let RelocationTarget::Symbol(index) = relocation.target() else {
                panic!("the i128 conversion relocation targets a symbol");
            };
            object
                .symbol_by_index(index)
                .expect("the conversion target symbol parses")
                .name()
                .expect("the conversion target symbol has a name")
                .to_owned()
        })
        .collect()
}

fn check_cast(triple: &str, signed: bool, float_bits: u16, base_symbol: &str) {
    let record = cast_record(triple, signed, float_bits).unwrap_or_else(|capability| {
        panic!("{triple} does not lower the i128 conversion: {capability:?}")
    });
    let names = relocation_names(&object_bytes(&record));
    let expected = if triple.contains("apple") {
        format!("_{base_symbol}")
    } else {
        base_symbol.to_owned()
    };
    assert!(
        names.iter().any(|name| name == &expected),
        "{triple} does not emit the rustc compiler-rt conversion call: {names:?}"
    );
    assert!(
        names
            .iter()
            .all(|name| name == &expected || name == &format!(".refptr.{expected}")),
        "{triple} emits an unexpected conversion relocation: {names:?}"
    );
}

fn offset_after(text: &[u8], prefix: &[u8]) -> Option<u8> {
    text.windows(prefix.len() + 1)
        .find(|window| window[..prefix.len()] == *prefix)
        .map(|window| window[prefix.len()])
}

fn check_windows_x86_64_uses_indirect_compiler_rt_argument() {
    let record = cast_record(X86_64_WINDOWS, true, 64)
        .expect("Windows x86-64 i128 conversion generation succeeds");
    let text = text_bytes(&object_bytes(&record));
    let low = offset_after(&text, &[0x48, 0x89, 0x4c, 0x24])
        .expect("Windows does not store the low input half to the stack");
    let high = offset_after(&text, &[0x48, 0x89, 0x54, 0x24])
        .expect("Windows does not store the high input half above the low half");
    assert_eq!(
        high,
        low + 8,
        "Windows does not place the input halves in one 16-byte object: {text:02x?}"
    );
    let lea = [0x48, 0x8d, 0x74, 0x24, low];
    let lea_position = text
        .windows(lea.len())
        .position(|window| window == lea)
        .expect("Windows does not pass the address of the input object");
    let call_position = text
        .windows(3)
        .position(|window| window == [0x41, 0xff, 0xd0])
        .expect("Windows does not call the conversion helper indirectly");
    assert!(
        text[lea_position + lea.len()..call_position]
            .windows(3)
            .any(|window| window == [0x48, 0x89, 0xf1]),
        "Windows does not move the input-object address into rcx before the call: {text:02x?}"
    );
}

fn check_i128_float_casts_use_compiler_rt_conversions() {
    for triple in [X86_64_LINUX, X86_64_WINDOWS, AARCH64_LINUX, AARCH64_MACOS] {
        check_cast(triple, true, 32, "__floattisf");
        check_cast(triple, true, 64, "__floattidf");
        check_cast(triple, false, 32, "__floatuntisf");
        check_cast(triple, false, 64, "__floatuntidf");
    }
    check_windows_x86_64_uses_indirect_compiler_rt_argument();
}

#[test]
fn i128_float_casts_use_compiler_rt_conversions() {
    check_i128_float_casts_use_compiler_rt_conversions();
}

fn float_to_int_code() -> Code {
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

fn float_to_int_raw(triple: &str, signed: bool, float_bits: u16) -> RawInstance {
    let mut raw = cast_raw(triple, signed, float_bits);
    raw.body.symbol = "floatcast".to_owned();
    raw.body.kind = BodyKind::Function(float_to_int_code());
    raw.abis = AbiRecords(vec![AbiRecord {
        convention: Convention::Rust,
        args: vec![direct(FLOAT)],
        ret: direct(INT),
        variadic: false,
        fixed_count: 1,
        can_unwind: false,
    }]);
    raw
}

fn float_to_int_record(
    triple: &str,
    signed: bool,
    float_bits: u16,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = float_to_int_raw(triple, signed, float_bits);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the float cast instance verifies");
    generate(body, abis, options())
}

fn check_float_to_int(triple: &str, signed: bool, float_bits: u16, base_symbol: &str) {
    let record = float_to_int_record(triple, signed, float_bits).unwrap_or_else(|capability| {
        panic!("{triple} does not lower the float-to-i128 conversion: {capability:?}")
    });
    let names = relocation_names(&object_bytes(&record));
    let expected = if triple.contains("apple") {
        format!("_{base_symbol}")
    } else {
        base_symbol.to_owned()
    };
    assert!(
        names.iter().any(|name| name == &expected),
        "{triple} does not emit the rustc compiler-rt conversion call: {names:?}"
    );
    assert!(
        names
            .iter()
            .all(|name| name == &expected || name == &format!(".refptr.{expected}")),
        "{triple} emits an unexpected conversion relocation: {names:?}"
    );
}

fn require_bytes(triple: &str, text: &[u8], needle: &[u8], evidence: &str) {
    assert!(
        has_sequence(text, needle),
        "{triple} lacks {evidence}: {text:02x?}"
    );
}

fn check_signed_x86_bounds(float_bits: u16, lower: &[u8], upper: &[u8]) {
    for triple in [X86_64_LINUX, X86_64_WINDOWS] {
        let record = float_to_int_record(triple, true, float_bits)
            .expect("x86-64 float-to-i128 generation succeeds");
        let text = text_bytes(&object_bytes(&record));
        require_bytes(triple, &text, lower, "the exact signed lower bound");
        require_bytes(triple, &text, upper, "the largest in-range upper bound");
        require_bytes(
            triple,
            &text,
            &[0, 0, 0, 0, 0, 0, 0, 0x80],
            "the signed minimum high half",
        );
        require_bytes(
            triple,
            &text,
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0x7f],
            "the signed maximum high half",
        );
        require_bytes(
            triple,
            &text,
            &[0x48, 0x0f, 0x4a],
            "the NaN conditional move",
        );
    }
}

fn check_windows_x86_64_reads_vector_compiler_rt_result() {
    let record = float_to_int_record(X86_64_WINDOWS, true, 64)
        .expect("Windows x86-64 float-to-i128 generation succeeds");
    let text = text_bytes(&object_bytes(&record));
    let low = position(&text, &[0x66, 0x48, 0x0f, 0x7e, 0xc0])
        .expect("Windows does not move the low vector-result half into rax");
    let shuffle = position(&text, &[0x66, 0x0f, 0x70, 0xc0, 0xee])
        .expect("Windows does not shift the high vector-result half down");
    let high = position(&text, &[0x66, 0x48, 0x0f, 0x7e, 0xc2])
        .expect("Windows does not move the high vector-result half into rdx");
    assert!(
        low < shuffle && shuffle < high,
        "Windows does not unpack the vector result low half first: {text:02x?}"
    );
}

fn check_aarch64_signed_saturation_evidence() {
    for triple in [AARCH64_LINUX, AARCH64_MACOS] {
        let record = float_to_int_record(triple, true, 64)
            .expect("AArch64 float-to-i128 generation succeeds");
        let text = text_bytes(&object_bytes(&record));
        require_bytes(
            triple,
            &text,
            &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xdf, 0x47],
            "the largest in-range upper bound",
        );
        require_bytes(
            triple,
            &text,
            &[0x00, 0x20, 0x60, 0x1e],
            "the input self-comparison for NaN",
        );
    }
}

fn check_float_i128_casts_use_compiler_rt_conversions() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        check_float_to_int(triple, true, 32, "__fixsfti");
        check_float_to_int(triple, true, 64, "__fixdfti");
        check_float_to_int(triple, false, 32, "__fixunssfti");
        check_float_to_int(triple, false, 64, "__fixunsdfti");
    }
    check_signed_x86_bounds(32, &[0, 0, 0, 0xff], &[0xff, 0xff, 0xff, 0x7e]);
    check_signed_x86_bounds(
        64,
        &[0, 0, 0, 0, 0, 0, 0xe0, 0xc7],
        &[0xff, 0xff, 0xff, 0xff, 0xff, 0xff, 0xdf, 0x47],
    );
    check_windows_x86_64_reads_vector_compiler_rt_result();
    check_aarch64_signed_saturation_evidence();
}

#[test]
fn float_i128_casts_use_compiler_rt_conversions() {
    check_float_i128_casts_use_compiler_rt_conversions();
}
