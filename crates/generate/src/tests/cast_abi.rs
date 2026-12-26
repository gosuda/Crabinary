use cranelift_codegen::ir::{Type, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{
    AbiId, AbiRecord, AbiRecords, ArgAbi, CastTarget, Convention, PassMode, Reg, RegKind,
};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::layout::{
    Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants,
};
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::read::ObjectSection;
use object::{BinaryFormat, Object};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{
    AARCH64_LINUX, LOC, X86_64_LINUX, block, cpu_for_triple, object_bytes, options, place,
};
use crate::{CodeRecord, generate};

const TWO_WORDS: LayoutId = LayoutId(0);
pub(super) const U64: LayoutId = LayoutId(1);
const U32: LayoutId = LayoutId(2);
const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
fn unsigned_int(bits: u16) -> Scalar {
    Scalar::Int {
        bits,
        signed: false,
    }
}

pub(super) fn single(size: u64, align: u64, repr: Repr, fields: Fields) -> Layout {
    Layout {
        size,
        align,
        repr,
        fields,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

pub(super) fn cast_layouts() -> LayoutTable {
    let two_words = single(
        16,
        8,
        Repr::Memory(Tail::Sized),
        Fields::Offsets(vec![
            Field {
                offset: 0,
                layout: U64,
            },
            Field {
                offset: 8,
                layout: U64,
            },
        ]),
    );
    let word = single(8, 8, Repr::Scalar(unsigned_int(64)), Fields::Primitive);
    LayoutTable(vec![two_words, word])
}

fn uniform_cast(kind: RegKind, size: u64, rest_size: u64) -> CastTarget {
    CastTarget {
        prefix: Vec::new(),
        rest_offset: None,
        rest: Reg { kind, size },
        rest_size,
        rest_consecutive: false,
    }
}

fn word_cast(rest_size: u64) -> CastTarget {
    uniform_cast(RegKind::Integer, 8, rest_size)
}

fn float_then_word_cast() -> CastTarget {
    CastTarget {
        prefix: vec![Reg {
            kind: RegKind::Float,
            size: 8,
        }],
        ..word_cast(8)
    }
}

fn padded_word_layouts() -> LayoutTable {
    let mut layouts = cast_layouts();
    let Fields::Offsets(fields) = &mut layouts.0[0].fields else {
        panic!("the cast layout has offsets");
    };
    fields[1].layout = U32;
    layouts.0.push(single(
        4,
        4,
        Repr::Scalar(unsigned_int(32)),
        Fields::Primitive,
    ));
    layouts
}

fn boundary_layouts(size: u64, align: u64) -> LayoutTable {
    let mut layouts = cast_layouts();
    layouts.0[0].size = size;
    layouts.0[0].align = align;
    layouts
}

fn cast_mode(rest_size: u64) -> PassMode {
    PassMode::Cast {
        pad_i32: false,
        cast: word_cast(rest_size),
    }
}

pub(super) fn cast_arg(rest_size: u64) -> ArgAbi {
    ArgAbi {
        layout: TWO_WORDS,
        mode: cast_mode(rest_size),
    }
}

pub(super) fn cast_abi(rest_size: u64) -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        args: vec![cast_arg(rest_size)],
        ret: cast_arg(rest_size),
        variadic: false,
        fixed_count: 1,
        can_unwind: false,
    }
}

fn caller_code() -> Code {
    let call_block = block(TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(1),
        },
        args: vec![Operand::Copy(place(1))],
        destination: place(2),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    let mut return_block = block(TerminatorKind::Return);
    return_block.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Copy(place(2))),
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![TWO_WORDS, TWO_WORDS, TWO_WORDS],
        arg_count: 1,
        blocks: vec![call_block, return_block],
    }
}

fn cast_raw(triple: &str) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(caller_code()),
        symbol: "castcaller".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: cast_layouts(),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec![Symbol {
            name: "castcallee".to_owned(),
            kind: SymbolKind::Function,
            weak: false,
        }],
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate cast ABI test")),
        body,
        abis: AbiRecords(vec![cast_abi(16), cast_abi(16)]),
    }
}

fn cast_record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = cast_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the cast ABI instance verifies");
    generate(body, abis, options())
}

fn assert_mode_shape(mode: PassMode, expected: &[Type]) {
    assert_mode_shape_in(mode, expected, &cast_layouts());
}

fn assert_mode_shape_in(mode: PassMode, expected: &[Type], layouts: &LayoutTable) {
    let mut abi = cast_abi(16);
    abi.args[0].mode = mode.clone();
    abi.ret.mode = mode;
    let lowered = crate::abi::lower(
        &abi,
        layouts,
        CallConv::SystemV,
        &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
    )
    .expect("the cast ABI lowers");
    let params = lowered
        .signature
        .params
        .iter()
        .map(|param| param.value_type)
        .collect::<Vec<_>>();
    let returns = lowered
        .signature
        .returns
        .iter()
        .map(|param| param.value_type)
        .collect::<Vec<_>>();
    assert_eq!(params.as_slice(), expected);
    assert_eq!(returns.as_slice(), expected);
}

fn text_bytes(bytes: &[u8]) -> Vec<u8> {
    let object = object::File::parse(bytes).expect("the cast ABI object parses");
    let section = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Text)
        .expect("the cast ABI object has a text section");
    section.data().expect("the text section has bytes").to_vec()
}

fn check_cast_signature_uses_two_machine_words_in_order() {
    assert_mode_shape(cast_mode(16), &[types::I64, types::I64]);
}

fn check_cast_objects_cover_the_object_matrix() {
    for (triple, format) in [
        (X86_64_LINUX, BinaryFormat::Elf),
        (AARCH64_LINUX, BinaryFormat::Elf),
        (X86_64_MACOS, BinaryFormat::MachO),
        (AARCH64_MACOS, BinaryFormat::MachO),
        (X86_64_WINDOWS, BinaryFormat::Coff),
        (AARCH64_WINDOWS, BinaryFormat::Coff),
    ] {
        let record = cast_record(triple).expect("cast ABI generation succeeds");
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the object parses");
        assert_eq!(object.format(), format);
    }
}

fn check_sysv_x64_cast_dataflow_uses_oracle_registers() {
    for triple in [X86_64_LINUX, X86_64_MACOS] {
        let record = cast_record(triple).expect("SysV cast ABI generation succeeds");
        let text = text_bytes(&object_bytes(&record));
        assert!(
            super::cast_abi_x86::sysv_cast_dataflow_is_ordered(&text),
            "SysV cast words are not forwarded in oracle order for {triple}: {text:02x?}"
        );
    }
}

fn check_mixed_prefix_cast_matches_the_sysv_oracle_shape() {
    let cast = float_then_word_cast();
    let mode = PassMode::Cast {
        pad_i32: false,
        cast,
    };
    assert_mode_shape(mode, &[types::F64, types::I64]);
}

fn check_narrow_prefix_uses_reprc_padding() {
    let mut cast = float_then_word_cast();
    cast.prefix[0].size = 4;
    let mode = PassMode::Cast {
        pad_i32: false,
        cast,
    };
    assert_mode_shape(mode, &[types::F32, types::I64]);
}

fn check_rounded_final_piece_can_cover_trailing_padding() {
    assert_mode_shape_in(
        cast_mode(12),
        &[types::I64, types::I64],
        &padded_word_layouts(),
    );
}

fn check_unsupported_cast_boundaries_are_typed_refusals() {
    let vector = uniform_cast(RegKind::Vector, 16, 16);
    let nonpower = uniform_cast(RegKind::Integer, 5, 5);
    let mut empty_rest_gap = float_then_word_cast();
    empty_rest_gap.rest_size = 0;
    empty_rest_gap.rest_offset = Some(16);
    let zero_unit = CastTarget {
        rest: Reg {
            kind: RegKind::Integer,
            size: 0,
        },
        rest_size: 1,
        ..word_cast(16)
    };
    for (cast, size, align, pad_i32) in [
        (vector, 16, 8, false),
        (
            CastTarget {
                rest_consecutive: true,
                ..word_cast(16)
            },
            16,
            8,
            false,
        ),
        (word_cast(16), 16, 8, true),
        (nonpower, 5, 1, false),
        (zero_unit, 16, 8, false),
        (empty_rest_gap, 16, 8, false),
        (word_cast(8), 16, 8, false),
        (word_cast(24), 16, 8, false),
        (word_cast(72), 72, 8, false),
    ] {
        let mode = PassMode::Cast { pad_i32, cast };
        let mut abi = cast_abi(16);
        abi.args[0].mode = mode.clone();
        abi.ret.mode = mode;
        let result = crate::abi::lower(
            &abi,
            &boundary_layouts(size, align),
            CallConv::SystemV,
            &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
        );
        assert!(result.is_err(), "cast boundary {size}/{align} lowers");
    }
    let mut abi = cast_abi(16);
    let mut cast = float_then_word_cast();
    cast.rest_size = 64;
    let mode = PassMode::Cast {
        pad_i32: false,
        cast,
    };
    abi.args[0].mode = mode.clone();
    abi.ret.mode = mode;
    let result = crate::abi::lower(
        &abi,
        &boundary_layouts(72, 8),
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    );
    assert!(result.is_err(), "the scoped cast piece limit lowers");
}
#[test]
fn cast_signature_uses_two_machine_words_in_order() {
    check_cast_signature_uses_two_machine_words_in_order();
}

#[test]
fn cast_objects_cover_the_object_matrix() {
    check_cast_objects_cover_the_object_matrix();
}

#[test]
fn sysv_x64_cast_dataflow_uses_oracle_registers() {
    check_sysv_x64_cast_dataflow_uses_oracle_registers();
}

#[test]
fn mixed_prefix_cast_matches_the_sysv_oracle_shape() {
    check_mixed_prefix_cast_matches_the_sysv_oracle_shape();
}

#[test]
fn narrow_prefix_uses_reprc_padding() {
    check_narrow_prefix_uses_reprc_padding();
}

#[test]
fn rounded_final_piece_can_cover_trailing_padding() {
    check_rounded_final_piece_can_cover_trailing_padding();
}

#[test]
fn unsupported_cast_boundaries_are_typed_refusals() {
    check_unsupported_cast_boundaries_are_typed_refusals();
}
