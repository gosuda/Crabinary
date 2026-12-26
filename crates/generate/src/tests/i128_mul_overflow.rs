use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::key::{OptLevel, Options};
use instance::layout::{
    Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants,
};
use instance::mir::{
    BinaryOp, Operand, Place, Projection, ProjectionKind, Rvalue, Statement, StatementKind,
};
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _};
use object::{Architecture, BinaryFormat, Object, SectionKind as ObjectSectionKind};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::i128_abi::has_sequence;
use super::{LOC, block, cpu_for_triple, object_bytes, place};
use crate::{CodeRecord, SectionKind, SymbolKind, SymbolLinkage, generate};

const INT128: LayoutId = LayoutId(0);
const BOOL: LayoutId = LayoutId(1);
const PAIR: LayoutId = LayoutId(2);
const PTR_PAIR: LayoutId = LayoutId(3);
const UNIT: LayoutId = LayoutId(4);
const SYMBOL_NAME: &str = "mul_overflow_128";

struct TargetCase {
    triple: &'static str,
    format: BinaryFormat,
    arch: Architecture,
}

const TARGETS: [TargetCase; 5] = [
    TargetCase {
        triple: "x86_64-unknown-linux-gnu",
        format: BinaryFormat::Elf,
        arch: Architecture::X86_64,
    },
    TargetCase {
        triple: "x86_64-pc-windows-msvc",
        format: BinaryFormat::Coff,
        arch: Architecture::X86_64,
    },
    TargetCase {
        triple: "aarch64-unknown-linux-gnu",
        format: BinaryFormat::Elf,
        arch: Architecture::Aarch64,
    },
    TargetCase {
        triple: "aarch64-apple-darwin",
        format: BinaryFormat::MachO,
        arch: Architecture::Aarch64,
    },
    TargetCase {
        triple: "aarch64-pc-windows-msvc",
        format: BinaryFormat::Coff,
        arch: Architecture::Aarch64,
    },
];

const PROFILES: [(&str, OptLevel, bool); 2] = [
    ("none", OptLevel::None, false),
    ("speed-regalloc", OptLevel::Speed, true),
];

fn scalar_layout(size: u64, repr: Scalar, pointee: Option<LayoutId>) -> Layout {
    Layout {
        size,
        align: size,
        repr: Repr::Scalar(repr),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee,
    }
}

fn layouts(signed: bool) -> LayoutTable {
    let pair = Layout {
        size: 32,
        align: 16,
        repr: Repr::Memory(Tail::Sized),
        fields: Fields::Offsets(vec![
            Field {
                offset: 0,
                layout: INT128,
            },
            Field {
                offset: 16,
                layout: BOOL,
            },
        ]),
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    };
    let unit = Layout {
        size: 0,
        align: 1,
        repr: Repr::Memory(Tail::Sized),
        fields: Fields::Offsets(Vec::new()),
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    };
    LayoutTable(vec![
        scalar_layout(16, Scalar::Int { bits: 128, signed }, None),
        scalar_layout(
            1,
            Scalar::Int {
                bits: 8,
                signed: false,
            },
            None,
        ),
        pair,
        scalar_layout(8, Scalar::Pointer, Some(PAIR)),
        unit,
    ])
}

fn direct(layout: LayoutId) -> ArgAbi {
    ArgAbi {
        layout,
        mode: PassMode::Direct(Extension::None),
    }
}

fn overflow_code(op: BinaryOp) -> Code {
    let deref_out = Place {
        local: place(1).local,
        projection: vec![Projection {
            kind: ProjectionKind::Deref,
            layout: PAIR,
        }],
    };
    let mut entry = block(TerminatorKind::Return);
    entry.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: deref_out,
            value: Rvalue::Binary {
                op,
                left: Operand::Copy(place(2)),
                right: Operand::Copy(place(3)),
            },
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![UNIT, PTR_PAIR, INT128, INT128],
        arg_count: 3,
        blocks: vec![entry],
    }
}

fn compile_overflow(
    triple: &str,
    signed: bool,
    op: BinaryOp,
    opt_level: OptLevel,
    regalloc_checker: bool,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let body = Body {
        kind: BodyKind::Function(overflow_code(op)),
        symbol: SYMBOL_NAME.to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: layouts(signed),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate i128 mul overflow test")),
        body,
        abis: AbiRecords(vec![AbiRecord {
            convention: Convention::C,
            args: vec![direct(PTR_PAIR), direct(INT128), direct(INT128)],
            ret: ArgAbi {
                layout: UNIT,
                mode: PassMode::Ignore,
            },
            variadic: false,
            fixed_count: 3,
            can_unwind: false,
        }]),
    };
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the i128 overflow instance verifies");
    let options = Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level,
        regalloc_checker,
    };
    generate(body, abis, options)
}

fn x86_mul_count(text: &[u8]) -> usize {
    text.windows(3)
        .filter(|window| window[0] & 0xf8 == 0x48 && window[1] == 0xf7 && window[2] & 0xf8 == 0xe0)
        .count()
}

fn x86_has_setcc(text: &[u8], condition: u8) -> bool {
    text.windows(3)
        .any(|window| window[0] == 0x0f && window[1] == condition && window[2] & 0xc0 == 0xc0)
}

fn aarch64_word_count(text: &[u8], mask: u32, pattern: u32) -> usize {
    text.as_chunks::<4>()
        .0
        .iter()
        .filter(|chunk| u32::from_le_bytes(**chunk) & mask == pattern)
        .count()
}

fn assert_record_invariants<'a>(record: &'a CodeRecord, triple: &str, profile: &str) -> &'a [u8] {
    assert_eq!(
        record.relocations(),
        &[],
        "{triple} ({profile}) emitted unexpected record relocations"
    );
    let [section] = record.sections() else {
        panic!("{triple} ({profile}) must emit exactly one section");
    };
    assert_eq!(section.kind, SectionKind::Text);
    assert_ne!(
        section.bytes.len(),
        0,
        "{triple} ({profile}) emitted an empty text section"
    );
    let [symbol] = record.symbols() else {
        panic!("{triple} ({profile}) must emit exactly one symbol");
    };
    assert_eq!(symbol.name, SYMBOL_NAME);
    assert_eq!(symbol.kind, SymbolKind::Function);
    assert_eq!(symbol.linkage, SymbolLinkage::Hidden);
    assert_eq!(symbol.section, Some(0));
    assert_eq!(symbol.offset, 0);
    assert_eq!(symbol.size, u64::try_from(section.bytes.len()).unwrap());
    &section.bytes
}

fn assert_object_invariants(
    bytes: &[u8],
    target: &TargetCase,
    expected_text: &[u8],
    profile: &str,
) {
    let label = format!("{} ({profile})", target.triple);
    let parsed = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    assert_eq!(
        parsed.format(),
        target.format,
        "{label} object format mismatch"
    );
    assert_eq!(
        parsed.architecture(),
        target.arch,
        "{label} architecture mismatch"
    );
    let reloc_count = parsed
        .sections()
        .flat_map(|section| section.relocations())
        .count();
    assert_eq!(
        reloc_count, 0,
        "{label} emitted unexpected object relocations"
    );
    let text_section = parsed
        .sections()
        .find(|section| section.kind() == ObjectSectionKind::Text)
        .expect("the object has a text section");
    assert_eq!(
        text_section.data().expect("the text section has data"),
        expected_text,
        "{label} text bytes differ from code record"
    );
    assert!(
        parsed.symbols().all(|symbol| !symbol.is_undefined()),
        "{label} must not reference undefined symbols"
    );
    let expected_name = if target.format == BinaryFormat::MachO {
        "_mul_overflow_128"
    } else {
        SYMBOL_NAME
    };
    let defined = parsed
        .symbols()
        .find(|symbol| symbol.name() == Ok(expected_name))
        .unwrap_or_else(|| panic!("{label} misses defined symbol {expected_name}"));
    assert!(
        !defined.is_undefined(),
        "{label} symbol {expected_name} is undefined"
    );
    assert_eq!(
        defined.kind(),
        object::SymbolKind::Text,
        "{label} symbol {expected_name} must be a text symbol"
    );
}

fn assert_x86_mul_invariants(text: &[u8], signed: bool, label: &str) {
    assert!(
        x86_mul_count(text) >= 3,
        "{label} lacks unsigned 64x64->128 mul instructions: {text:02x?}"
    );
    assert!(x86_has_setcc(text, 0x90), "{label} lacks seto: {text:02x?}");
    assert!(x86_has_setcc(text, 0x92), "{label} lacks setb: {text:02x?}");
    assert!(
        x86_has_setcc(text, 0x95),
        "{label} lacks setne: {text:02x?}"
    );
    let has_seta = x86_has_setcc(text, 0x97);
    let has_max = has_sequence(text, &i64::MAX.to_le_bytes());
    let has_min = has_sequence(text, &i64::MIN.to_le_bytes());
    assert_eq!(
        has_seta, signed,
        "{label} seta presence must match signed={signed}: {text:02x?}"
    );
    assert_eq!(
        has_max, signed,
        "{label} i64::MAX bound presence must match signed={signed}: {text:02x?}"
    );
    assert_eq!(
        has_min, signed,
        "{label} i64::MIN bound presence must match signed={signed}: {text:02x?}"
    );
}

fn assert_aarch64_mul_invariants(text: &[u8], signed: bool, label: &str) {
    let umulh = aarch64_word_count(text, 0xffe0_fc00, 0x9bc0_7c00);
    let mul = aarch64_word_count(text, 0xffe0_fc00, 0x9b00_7c00);
    let csel = aarch64_word_count(text, 0xffe0_0c00, 0x9a80_0000);
    assert!(umulh >= 3, "{label} lacks umulh instructions: {text:02x?}");
    assert!(mul >= 3, "{label} lacks mul instructions: {text:02x?}");
    assert_eq!(
        csel > 0,
        signed,
        "{label} csel presence must match signed={signed}: {text:02x?}"
    );
}

fn check_overflow_case(
    target: &TargetCase,
    profile: (&str, OptLevel, bool),
    signed: bool,
    op: BinaryOp,
) {
    let (profile_name, opt_level, regalloc_checker) = profile;
    let record = compile_overflow(target.triple, signed, op, opt_level, regalloc_checker)
        .expect("i128 overflow generation succeeds");
    let text = assert_record_invariants(&record, target.triple, profile_name);
    let bytes = object_bytes(&record);
    assert_object_invariants(&bytes, target, text, profile_name);
    if op != BinaryOp::MulWithOverflow {
        return;
    }
    let label = format!("{} ({profile_name}, signed={signed})", target.triple);
    match target.arch {
        Architecture::X86_64 => assert_x86_mul_invariants(text, signed, &label),
        Architecture::Aarch64 => assert_aarch64_mul_invariants(text, signed, &label),
        other => panic!("unexpected target architecture {other:?}"),
    }
}

#[test]
fn i128_mul_with_overflow_lowers_across_targets_and_profiles() {
    for target in &TARGETS {
        for profile in PROFILES {
            check_overflow_case(target, profile, false, BinaryOp::MulWithOverflow);
            check_overflow_case(target, profile, true, BinaryOp::MulWithOverflow);
        }
    }
}

#[test]
fn i128_add_and_sub_with_overflow_lower_across_targets_and_profiles() {
    for target in &TARGETS {
        for profile in PROFILES {
            check_overflow_case(target, profile, false, BinaryOp::AddWithOverflow);
            check_overflow_case(target, profile, true, BinaryOp::AddWithOverflow);
            check_overflow_case(target, profile, false, BinaryOp::SubWithOverflow);
            check_overflow_case(target, profile, true, BinaryOp::SubWithOverflow);
        }
    }
}
