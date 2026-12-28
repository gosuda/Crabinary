use cranelift_codegen::ir::types;
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants};
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::read::ObjectSection;
use object::{Architecture, BinaryFormat, Object};
use receipt::digest::Digest;

mod boundary;
mod constant;
mod dataflow;

use dataflow::{aarch64_pair_dataflow_is_ordered, x64_pair_dataflow_is_ordered};
use receipt::keys::Pin;

use super::{
    AARCH64_LINUX, LOC, X86_64_LINUX, block, cpu_for_triple, object_bytes, options, place,
};
use crate::{CodeRecord, generate};

const WIDE: LayoutId = LayoutId(0);
const SLICE_U8: LayoutId = LayoutId(1);
const U8: LayoutId = LayoutId(2);
const PAIR64: LayoutId = LayoutId(3);
const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const RCX: u8 = 1;
const RDX: u8 = 2;
const RSI: u8 = 6;
const RDI: u8 = 7;

fn x86_64_triple() -> target_lexicon::Triple {
    X86_64_LINUX.parse().expect("the x86-64 triple parses")
}

fn unsigned_int(bits: u16) -> Scalar {
    Scalar::Int {
        bits,
        signed: false,
    }
}

fn single(size: u64, align: u64, repr: Repr, fields: Fields, pointee: Option<LayoutId>) -> Layout {
    Layout {
        size,
        align,
        repr,
        fields,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee,
    }
}

fn pair_layouts() -> LayoutTable {
    let wide = single(
        16,
        8,
        Repr::ScalarPair(Scalar::Pointer, unsigned_int(64)),
        Fields::Primitive,
        Some(SLICE_U8),
    );
    let slice = single(
        0,
        1,
        Repr::Memory(Tail::Slice),
        Fields::Array {
            element: U8,
            stride: 1,
            count: 0,
        },
        None,
    );
    let byte = single(1, 1, Repr::Scalar(unsigned_int(8)), Fields::Primitive, None);
    let pair64 = single(
        16,
        8,
        Repr::ScalarPair(unsigned_int(64), unsigned_int(64)),
        Fields::Primitive,
        None,
    );
    LayoutTable(vec![wide, slice, byte, pair64])
}

fn pair_arg() -> ArgAbi {
    ArgAbi {
        layout: WIDE,
        mode: PassMode::Pair(Extension::None, Extension::None),
    }
}

fn pair_abi() -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        args: vec![pair_arg()],
        ret: pair_arg(),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn caller_code() -> Code {
    let mut call_block = block(TerminatorKind::Call {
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
    call_block.statements.clear();
    Code {
        abi: AbiId(0),
        locals: vec![WIDE, WIDE, WIDE],
        arg_count: 1,
        blocks: vec![call_block, return_block],
    }
}

fn pair_raw(triple: &str) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(caller_code()),
        symbol: "paircaller".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: pair_layouts(),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec![Symbol {
            name: "paircallee".to_owned(),
            kind: SymbolKind::Function,
            weak: false,
        }],
        comp_dir: ".".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate scalar-pair ABI test")),
        body,
        abis: AbiRecords(vec![pair_abi(), pair_abi()]),
    }
}

fn pair_record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = pair_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the scalar-pair instance verifies");
    generate(body, abis, options())
}

fn text_bytes(bytes: &[u8]) -> Vec<u8> {
    let object = object::File::parse(bytes).expect("the scalar-pair object parses");
    let section = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Text)
        .expect("the scalar-pair object has a text section");
    section.data().expect("the text section has bytes").to_vec()
}

fn wide_pair_layouts(wide_second: bool) -> LayoutTable {
    let wide = Scalar::Int {
        bits: 128,
        signed: false,
    };
    let narrow = unsigned_int(64);
    let (first, second) = if wide_second {
        (narrow, wide)
    } else {
        (wide, narrow)
    };
    let wide = single(
        24,
        8,
        Repr::ScalarPair(first, second),
        Fields::Primitive,
        None,
    );
    LayoutTable(vec![wide])
}

fn check_wide_pair_components_are_typed_refusals() {
    for wide_second in [false, true] {
        let abi = AbiRecord {
            convention: Convention::Rust,
            args: vec![ArgAbi {
                layout: LayoutId(0),
                mode: PassMode::Pair(Extension::None, Extension::None),
            }],
            ret: ArgAbi {
                layout: LayoutId(0),
                mode: PassMode::Ignore,
            },
            variadic: false,
            fixed_count: 1,
            promoted: Vec::new(),
            can_unwind: false,
        };
        let Err(capability) = crate::abi::lower(
            &abi,
            &wide_pair_layouts(wide_second),
            CallConv::SystemV,
            &x86_64_triple(),
        ) else {
            panic!("a wide scalar-pair boundary case is refused");
        };
        assert_eq!(capability.name(), "unknown");
    }
}

fn check_pair_signature_uses_two_machine_words_in_order() {
    let lowered = crate::abi::lower(
        &pair_abi(),
        &pair_layouts(),
        CallConv::SystemV,
        &x86_64_triple(),
    )
    .expect("the scalar-pair ABI lowers");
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
    assert_eq!(params, [types::I64, types::I64]);
    assert_eq!(returns, [types::I64, types::I64]);
}

fn check_pair_objects_cover_the_object_matrix() {
    for (triple, format, architecture) in [
        (X86_64_LINUX, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_LINUX, BinaryFormat::Elf, Architecture::Aarch64),
        (X86_64_MACOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_MACOS, BinaryFormat::MachO, Architecture::Aarch64),
        (X86_64_WINDOWS, BinaryFormat::Coff, Architecture::X86_64),
        (AARCH64_WINDOWS, BinaryFormat::Coff, Architecture::Aarch64),
    ] {
        let record = pair_record(triple).expect("scalar-pair generation succeeds");
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the object parses");
        assert_eq!(
            (object.format(), object.architecture()),
            (format, architecture)
        );
    }
}

fn check_sysv_x64_pair_call_uses_oracle_argument_and_return_registers() {
    for triple in [X86_64_LINUX, X86_64_MACOS] {
        let record = pair_record(triple).expect("SysV scalar-pair generation succeeds");
        let text = text_bytes(&object_bytes(&record));
        assert!(
            x64_pair_dataflow_is_ordered(&text, RDI, RSI),
            "SysV pair words are not forwarded in oracle order for {triple}: {text:02x?}"
        );
    }
}

fn check_aarch64_pair_call_uses_oracle_argument_and_return_registers() {
    for triple in [AARCH64_LINUX, AARCH64_MACOS, AARCH64_WINDOWS] {
        let record = pair_record(triple).expect("AArch64 scalar-pair generation succeeds");
        let text = text_bytes(&object_bytes(&record));
        assert!(
            aarch64_pair_dataflow_is_ordered(&text),
            "AArch64 pair words are not forwarded in oracle order for {triple}: {text:02x?}"
        );
    }
}

fn check_windows_x64_pair_call_uses_oracle_argument_and_return_registers() {
    let record = pair_record(X86_64_WINDOWS).expect("Windows scalar-pair generation succeeds");
    let text = text_bytes(&object_bytes(&record));
    assert!(
        x64_pair_dataflow_is_ordered(&text, RCX, RDX),
        "pair words are not forwarded in oracle order: {text:02x?}"
    );
}

#[test]
fn wide_pair_components_are_typed_refusals() {
    check_wide_pair_components_are_typed_refusals();
}

#[test]
fn wide_integer_boundary_without_later_integer_is_accepted() {
    boundary::check_wide_integer_boundary_without_later_integer_is_accepted();
}

#[test]
fn pair_after_wide_integer_boundary_is_a_typed_refusal() {
    boundary::check_pair_after_wide_integer_boundary_is_a_typed_refusal();
}

#[test]
fn indirect_pair_constant_reaches_call_arguments_in_order() {
    constant::check_indirect_pair_constant_reaches_call_arguments_in_order();
}

#[test]
fn exact_relocation_in_indirect_pair_constant_reaches_call_arguments() {
    constant::check_exact_relocation_in_indirect_pair_constant_reaches_call_arguments();
}

#[test]
fn partial_relocation_in_indirect_pair_constant_is_a_typed_refusal() {
    constant::check_partial_relocation_in_indirect_pair_constant_is_a_typed_refusal();
}

#[test]
fn truncated_indirect_pair_constant_is_a_typed_refusal() {
    constant::check_truncated_indirect_pair_constant_is_a_typed_refusal();
}

#[test]
fn pair_signature_uses_two_machine_words_in_order() {
    check_pair_signature_uses_two_machine_words_in_order();
}

#[test]
fn pair_objects_cover_the_object_matrix() {
    check_pair_objects_cover_the_object_matrix();
}

#[test]
fn sysv_x64_pair_call_uses_oracle_argument_and_return_registers() {
    check_sysv_x64_pair_call_uses_oracle_argument_and_return_registers();
}

#[test]
fn aarch64_pair_call_uses_oracle_argument_and_return_registers() {
    check_aarch64_pair_call_uses_oracle_argument_and_return_registers();
}

#[test]
fn windows_x64_pair_call_uses_oracle_argument_and_return_registers() {
    check_windows_x64_pair_call_uses_oracle_argument_and_return_registers();
}
