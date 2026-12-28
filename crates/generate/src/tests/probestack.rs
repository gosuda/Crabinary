use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use instance::mir::{BinaryOp, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::verify::verify;
use object::read::ObjectSection;
use object::{Object, SectionKind};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{LOC, block, object_bytes, place};
use crate::{CodeRecord, generate};

const U64: LayoutId = LayoutId(0);
const LIVE_VALUES: u32 = 1200;

fn u64_layout() -> Layout {
    Layout {
        size: 8,
        align: 8,
        repr: Repr::Scalar(Scalar::Int {
            bits: 64,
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

fn wide_abi() -> AbiRecord {
    AbiRecord {
        convention: Convention::C,
        args: Vec::new(),
        ret: ArgAbi {
            layout: U64,
            mode: PassMode::Direct(Extension::None),
        },
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn wide_code() -> Code {
    let mut source = block(instance::terminator::TerminatorKind::Return);
    for local in 0..=LIVE_VALUES {
        source.statements.push(Statement {
            loc: LOC,
            kind: StatementKind::Assign {
                place: place(local),
                value: Rvalue::Use(Operand::Constant(ConstId(local))),
            },
        });
    }
    for local in 1..=LIVE_VALUES {
        source.statements.push(Statement {
            loc: LOC,
            kind: StatementKind::Assign {
                place: place(0),
                value: Rvalue::Binary {
                    op: BinaryOp::Add,
                    left: Operand::Copy(place(0)),
                    right: Operand::Copy(place(local)),
                },
            },
        });
    }
    Code {
        abi: AbiId(0),
        locals: vec![U64; usize::try_from(LIVE_VALUES).unwrap() + 1],
        arg_count: 0,
        blocks: vec![source],
    }
}

fn wide_constants() -> Vec<Constant> {
    (0..=LIVE_VALUES)
        .map(|index| Constant {
            layout: U64,
            value: ConstValue::Scalar(ConstScalar::Int(u128::from(
                u64::from(index).wrapping_mul(0x9e37_79b9_7f4a_7c15) | 0x8000_0000_0000_0000,
            ))),
        })
        .collect()
}

fn wide_record(triple: &str, cpu: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let body = Body {
        kind: BodyKind::Function(wide_code()),
        symbol: "wide".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: LayoutTable(vec![u64_layout()]),
        constants: wide_constants(),
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: ".".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu.to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate probestack test")),
        body,
        abis: AbiRecords(vec![wide_abi()]),
    };
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the wide instance verifies");
    generate(body, abis, super::options())
}

fn text_bytes(object_bytes: &[u8]) -> Vec<u8> {
    let object = object::File::parse(object_bytes).expect("the wide object parses");
    let section = object
        .sections()
        .find(|section| section.kind() == SectionKind::Text)
        .expect("the wide object has a text section");
    section.data().expect("the text section has bytes").to_vec()
}

fn position(bytes: &[u8], needle: &[u8]) -> Option<usize> {
    bytes.windows(needle.len()).position(|part| part == needle)
}

fn has_x86_inline_probe(bytes: &[u8]) -> bool {
    const SUB_AND_TOUCH: [u8; 14] = [
        0x48, 0x81, 0xec, 0x00, 0x10, 0x00, 0x00, 0xc7, 0x04, 0x24, 0x00, 0x00, 0x00, 0x00,
    ];
    position(bytes, &SUB_AND_TOUCH).is_some_and(|index| index < 128)
}

fn has_aarch64_inline_probe(bytes: &[u8]) -> bool {
    const SUB_AND_TOUCH: [u8; 8] = [0xff, 0x07, 0x40, 0xd1, 0xff, 0x03, 0x00, 0xb8];
    position(bytes, &SUB_AND_TOUCH).is_some_and(|index| index < 128)
}

fn check_a_wide_x86_64_frame_uses_inline_guard_page_probes() {
    let record =
        wide_record("x86_64-unknown-linux-gnu", "x86-64").expect("wide x86-64 generation succeeds");
    let bytes = object_bytes(&record);
    let text = text_bytes(&bytes);
    assert!(
        has_x86_inline_probe(&text),
        "wide x86-64 frame has no inline guard-page probe sequence"
    );
}

fn check_a_wide_aarch64_frame_uses_inline_guard_page_probes() {
    let record = wide_record("aarch64-unknown-linux-gnu", "generic")
        .expect("wide AArch64 generation succeeds");
    let bytes = object_bytes(&record);
    let text = text_bytes(&bytes);
    assert!(
        has_aarch64_inline_probe(&text),
        "wide AArch64 frame has no inline guard-page probe sequence"
    );
}

#[test]
fn a_wide_x86_64_frame_uses_inline_guard_page_probes() {
    check_a_wide_x86_64_frame_uses_inline_guard_page_probes();
}

#[test]
fn a_wide_aarch64_frame_uses_inline_guard_page_probes() {
    check_a_wide_aarch64_frame_uses_inline_guard_page_probes();
}
