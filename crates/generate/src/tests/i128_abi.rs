use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use instance::mir::{Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use instance::verify::verify;
use object::read::ObjectSection;
use object::{Object, ObjectSymbol as _};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{LOC, block, cpu_for_triple, object_bytes, options, place};
use crate::{CodeRecord, generate};

pub(super) const I128: LayoutId = LayoutId(0);
const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";

pub(super) fn i128_layout() -> Layout {
    Layout {
        size: 16,
        align: 16,
        repr: Repr::Scalar(Scalar::Int {
            bits: 128,
            signed: false,
        }),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

pub(super) fn direct() -> ArgAbi {
    ArgAbi {
        layout: I128,
        mode: PassMode::Direct(Extension::None),
    }
}

fn second_code() -> Code {
    let mut source = block(TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Copy(place(2))),
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![I128, I128, I128],
        arg_count: 2,
        blocks: vec![source],
    }
}

pub(super) fn second_raw(triple: &str) -> RawInstance {
    let direct = direct();
    let body = Body {
        kind: BodyKind::Function(second_code()),
        symbol: "second".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: LayoutTable(vec![i128_layout()]),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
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
        pin: Pin::new(Digest::of(b"crab generate i128 test")),
        body,
        abis: AbiRecords(vec![AbiRecord {
            convention: Convention::Rust,
            args: vec![direct.clone(), direct.clone()],
            ret: direct,
            variadic: false,
            fixed_count: 2,
            promoted: Vec::new(),
            can_unwind: false,
        }]),
    }
}

fn second_record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = second_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the i128 second instance verifies");
    generate(body, abis, options())
}

fn constant_code() -> Code {
    let mut source = block(TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Constant(ConstId(0))),
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![I128],
        arg_count: 0,
        blocks: vec![source],
    }
}

pub(super) fn constant_raw(triple: &str) -> RawInstance {
    let mut raw = second_raw(triple);
    raw.body.symbol = "constant".to_owned();
    raw.body.kind = BodyKind::Function(constant_code());
    raw.body.constants = vec![Constant {
        layout: I128,
        value: ConstValue::Scalar(ConstScalar::Int(0x1234_5678_9abc_def0_fedc_ba98_7654_3210)),
    }];
    raw.abis = AbiRecords(vec![AbiRecord {
        convention: Convention::Rust,
        args: Vec::new(),
        ret: direct(),
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    }]);
    raw
}

fn constant_record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = constant_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the i128 constant instance verifies");
    generate(body, abis, options())
}

pub(super) fn relocation_names(bytes: &[u8]) -> Vec<String> {
    let object = object::File::parse(bytes).expect("the i128 object parses");
    object
        .sections()
        .flat_map(|section| section.relocations())
        .map(|(_, relocation)| {
            let object::read::RelocationTarget::Symbol(index) = relocation.target() else {
                panic!("the i128 relocation targets a symbol");
            };
            object
                .symbol_by_index(index)
                .expect("the relocation target symbol parses")
                .name()
                .expect("the relocation target symbol has a name")
                .to_owned()
        })
        .collect()
}

pub(super) fn text_bytes(object_bytes: &[u8]) -> Vec<u8> {
    let object = object::File::parse(object_bytes).expect("the i128 object parses");
    let section = object
        .sections()
        .find(|section| matches!(section.name(), Ok(".text" | "__text")))
        .expect("the i128 object has one text section");
    section.data().expect("the text section has bytes").to_vec()
}

pub(super) fn has_sequence(bytes: &[u8], sequence: &[u8]) -> bool {
    bytes
        .windows(sequence.len())
        .any(|window| window == sequence)
}

pub(super) fn position(bytes: &[u8], sequence: &[u8]) -> Option<usize> {
    bytes
        .windows(sequence.len())
        .position(|window| window == sequence)
}

fn check_i128_second_arguments_use_llvm_register_pairs() {
    let linux = second_record(X86_64_LINUX).expect("Linux i128 generation succeeds");
    let linux_text = text_bytes(&object_bytes(&linux));
    let low = position(&linux_text, &[0x48, 0x89, 0xd0])
        .or_else(|| position(&linux_text, &[0x48, 0x8b, 0xc2]))
        .expect("Linux i128 second does not move rdx into rax");
    let high = position(&linux_text, &[0x48, 0x89, 0xca])
        .or_else(|| position(&linux_text, &[0x48, 0x8b, 0xd1]))
        .expect("Linux i128 second does not move rcx into rdx");
    assert!(
        low < high,
        "Linux i128 second overwrites rdx before moving it into rax: {linux_text:02x?}"
    );

    let windows = second_record(X86_64_WINDOWS).expect("Windows i128 generation succeeds");
    let windows_text = text_bytes(&object_bytes(&windows));
    assert!(
        has_sequence(&windows_text, &[0x4c, 0x89, 0xc0])
            || has_sequence(&windows_text, &[0x4c, 0x8b, 0xc2]),
        "Windows i128 second does not move r8 into rax: {windows_text:02x?}"
    );
    assert!(
        has_sequence(&windows_text, &[0x4c, 0x89, 0xca])
            || has_sequence(&windows_text, &[0x4c, 0x8b, 0xd1]),
        "Windows i128 second does not move r9 into rdx: {windows_text:02x?}"
    );

    let aarch64 = second_record(AARCH64_LINUX).expect("AArch64 i128 generation succeeds");
    let aarch64_text = text_bytes(&object_bytes(&aarch64));
    assert!(
        has_sequence(&aarch64_text, &[0xe0, 0x03, 0x02, 0xaa]),
        "AArch64 i128 second does not move x2 into x0: {aarch64_text:02x?}"
    );
    assert!(
        has_sequence(&aarch64_text, &[0xe1, 0x03, 0x03, 0xaa]),
        "AArch64 i128 second does not move x3 into x1: {aarch64_text:02x?}"
    );
}

fn check_i128_constants_keep_all_128_bits() {
    let low = [0x48, 0xb8, 0x10, 0x32, 0x54, 0x76, 0x98, 0xba, 0xdc, 0xfe];
    let high = [0x48, 0xba, 0xf0, 0xde, 0xbc, 0x9a, 0x78, 0x56, 0x34, 0x12];
    for triple in [X86_64_LINUX, X86_64_WINDOWS] {
        let record = constant_record(triple).expect("x86-64 i128 constant generation succeeds");
        let text = text_bytes(&object_bytes(&record));
        let low_position = position(&text, &low)
            .unwrap_or_else(|| panic!("{triple} does not move the low half into rax: {text:02x?}"));
        let high_position = position(&text, &high).unwrap_or_else(|| {
            panic!("{triple} does not move the high half into rdx: {text:02x?}")
        });
        assert!(
            low_position < high_position,
            "{triple} writes the high half before the low half: {text:02x?}"
        );
    }

    let aarch64 =
        constant_record(AARCH64_LINUX).expect("AArch64 i128 constant generation succeeds");
    let text = text_bytes(&object_bytes(&aarch64));
    let low_group = [
        0x00, 0x42, 0x86, 0xd2, 0x80, 0xca, 0xae, 0xf2, 0x00, 0x53, 0xd7, 0xf2, 0x80, 0xdb, 0xff,
        0xf2,
    ];
    let high_group = [
        0x01, 0xde, 0x9b, 0xd2, 0x81, 0x57, 0xb3, 0xf2, 0x01, 0xcf, 0xca, 0xf2, 0x81, 0x46, 0xe2,
        0xf2,
    ];
    let low_position = position(&text, &low_group)
        .unwrap_or_else(|| panic!("AArch64 does not write the low half to x0: {text:02x?}"));
    let high_position = position(&text, &high_group)
        .unwrap_or_else(|| panic!("AArch64 does not write the high half to x1: {text:02x?}"));
    assert!(
        low_position < high_position,
        "AArch64 writes the high half before the low half: {text:02x?}"
    );
}

#[test]
fn i128_second_arguments_use_llvm_register_pairs() {
    check_i128_second_arguments_use_llvm_register_pairs();
}

#[test]
fn i128_constants_keep_all_128_bits() {
    check_i128_constants_keep_all_128_bits();
}
