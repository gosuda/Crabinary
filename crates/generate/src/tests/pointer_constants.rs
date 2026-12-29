use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Symbol, SymbolId, SymbolKind};
use instance::constant::{
    AllocId, Allocation, ConstId, ConstScalar, ConstValue, Constant, RelocTarget, Relocation,
};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use instance::mir::BlockId;
use instance::mir::{BinaryOp, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{SwitchCase, TerminatorKind};
use instance::verify::verify;

use super::i128_abi::{second_raw, text_bytes};
use super::{LOC, block, object_bytes, options, place};
use crate::{CodeRecord, generate};

const PTR: LayoutId = LayoutId(0);
const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn bool_layout() -> Layout {
    Layout {
        size: 1,
        align: 1,
        repr: Repr::Scalar(Scalar::Int {
            bits: 8,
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

fn pointer_layout() -> Layout {
    Layout {
        size: 8,
        align: 8,
        repr: Repr::Scalar(Scalar::Pointer),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn constant_code() -> instance::body::Code {
    let mut source = block(TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Constant(ConstId(0))),
        },
    });
    instance::body::Code {
        abi: AbiId(0),
        locals: vec![PTR],
        arg_count: 0,
        blocks: vec![source],
    }
}

fn pointer_raw(triple: &str, target: RelocTarget, addend: i64, kind: SymbolKind) -> RawInstance {
    let mut raw = second_raw(triple);
    raw.body.symbol = "pointer_constant".to_owned();
    raw.body.kind = instance::body::BodyKind::Function(constant_code());
    raw.body.layouts = LayoutTable(vec![pointer_layout()]);
    raw.body.constants = vec![Constant {
        layout: PTR,
        value: ConstValue::Scalar(ConstScalar::Pointer { target, addend }),
    }];
    raw.body.symbols = vec![Symbol {
        name: "pointee".to_owned(),
        kind,
        weak: false,
    }];
    raw.body.allocations = vec![Allocation {
        bytes: b"leaf".to_vec(),
        align: 1,
        mutable: false,
        relocations: Vec::new(),
    }];
    raw.abis = AbiRecords(vec![AbiRecord {
        convention: Convention::Rust,
        args: Vec::new(),
        ret: ArgAbi {
            layout: PTR,
            mode: PassMode::Direct(Extension::None),
        },
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    }]);
    raw
}

pub(super) fn pointer_record(
    triple: &str,
    target: RelocTarget,
    addend: i64,
    kind: SymbolKind,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = pointer_raw(triple, target, addend, kind);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the pointer constant instance verifies");
    generate(body, abis, options())
}

fn x86_has_add_three(text: &[u8]) -> bool {
    text.windows(6)
        .any(|window| window[0] == 0x48 && window[1] == 0x05 && window[2..6] == [3, 0, 0, 0])
        || text.windows(4).any(|window| {
            (0x48..=0x4f).contains(&window[0])
                && window[1] == 0x83
                && (window[2] & 0xf8) == 0xc0
                && window[3] == 3
        })
        || text.windows(7).any(|window| {
            (0x48..=0x4f).contains(&window[0])
                && window[1] == 0x81
                && (window[2] & 0xf8) == 0xc0
                && window[3..7] == [3, 0, 0, 0]
        })
}

fn aarch64_has_add_three(text: &[u8]) -> bool {
    let words = text
        .as_chunks::<4>()
        .0
        .iter()
        .map(|bytes| u32::from_le_bytes(*bytes))
        .collect::<Vec<_>>();
    if words
        .iter()
        .any(|word| word >> 24 == 0x91 && ((word >> 10) & 0xfff) == 3)
    {
        return true;
    }
    words.iter().any(|mov| {
        (mov & 0xffe0_0000) == 0xd280_0000
            && ((mov >> 5) & 0xffff) == 3
            && words.iter().any(|add| {
                (add & 0xffe0_0000) == 0x8b00_0000 && ((add >> 16) & 0x1f) == (mov & 0x1f)
            })
    })
}

fn has_add_three(triple: &str, text: &[u8]) -> bool {
    if triple.starts_with("x86_64") {
        x86_has_add_three(text)
    } else {
        aarch64_has_add_three(text)
    }
}

pub(super) fn expected_relocations(triple: &str) -> usize {
    if triple.starts_with("aarch64") { 2 } else { 1 }
}

pub(super) fn check_relocation_targets(
    record: &CodeRecord,
    expected_count: usize,
    expected_name: &str,
    exact_section: Option<usize>,
    context: &str,
) {
    assert_eq!(
        record.relocations().len(),
        expected_count,
        "{context} relocation count"
    );
    for relocation in record.relocations() {
        assert_eq!(relocation.section, 0);
        let symbol = &record.symbols()[relocation.symbol];
        assert_eq!(symbol.name, expected_name);
        if let Some(section) = exact_section {
            assert_eq!(symbol.section, Some(section));
        } else {
            assert_ne!(symbol.section, Some(0));
        }
    }
}

fn check_symbol_pointer_constants_use_text_relocations() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        for kind in [SymbolKind::Function, SymbolKind::Data] {
            let record = pointer_record(triple, RelocTarget::Symbol(SymbolId(0)), 3, kind)
                .expect("a symbol pointer constant lowers");
            let bytes = object_bytes(&record);
            object::File::parse(bytes.as_slice()).expect("the emitted object parses");
            check_relocation_targets(
                &record,
                expected_relocations(triple),
                "pointee",
                None,
                &format!("{triple} {kind:?}"),
            );
            let text = text_bytes(&bytes);
            assert!(
                has_add_three(triple, &text),
                "{triple} {kind:?} dropped the pointer addend: {text:02x?}"
            );
        }
    }
}

#[test]
fn symbol_pointer_constants_use_text_relocations() {
    check_symbol_pointer_constants_use_text_relocations();
}

fn check_leaf_allocation_pointer_constants_emit_data_sections() {
    for triple in [
        X86_64_LINUX,
        X86_64_WINDOWS,
        AARCH64_LINUX,
        AARCH64_MACOS,
        AARCH64_WINDOWS,
    ] {
        let record = pointer_record(triple, RelocTarget::Alloc(AllocId(0)), 3, SymbolKind::Data)
            .expect("a leaf allocation pointer constant lowers");
        let bytes = object_bytes(&record);
        object::File::parse(bytes.as_slice()).expect("the emitted object parses");
        assert_eq!(record.sections().len(), 2, "{triple} section count");
        assert_eq!(record.sections()[1].bytes, b"leaf");
        assert_eq!(record.sections()[1].align, 1);
        let data_name = if triple.ends_with("windows-msvc") {
            ".rdata"
        } else {
            ".rodata"
        };
        assert_eq!(record.sections()[1].name, data_name);
        check_relocation_targets(
            &record,
            expected_relocations(triple),
            "crab.alloc.0",
            Some(1),
            &format!("{triple} allocation"),
        );
        let text = text_bytes(&bytes);
        assert!(
            has_add_three(triple, &text),
            "{triple} dropped the allocation pointer addend: {text:02x?}"
        );
    }
}

#[test]
fn leaf_allocation_pointer_constants_emit_data_sections() {
    check_leaf_allocation_pointer_constants_emit_data_sections();
}

fn colliding_allocation_record(
    external_first: bool,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut colliding = pointer_raw(
        X86_64_LINUX,
        RelocTarget::Alloc(AllocId(0)),
        0,
        SymbolKind::Data,
    );
    colliding.body.symbols[0].name = "crab.alloc.0".to_owned();
    colliding.body.constants.push(Constant {
        layout: PTR,
        value: ConstValue::Scalar(ConstScalar::Pointer {
            target: RelocTarget::Symbol(SymbolId(0)),
            addend: 0,
        }),
    });
    if external_first {
        colliding.body.constants.swap(0, 1);
    }
    let (alloc, external) = if external_first { (1, 0) } else { (0, 1) };
    let (first, second) = if external_first {
        (external, alloc)
    } else {
        (alloc, external)
    };
    let constant = |id| Operand::Constant(ConstId(id));
    colliding.body.layouts = LayoutTable(vec![pointer_layout(), bool_layout()]);
    let compare = Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(1),
            value: Rvalue::Binary {
                op: BinaryOp::Eq,
                left: constant(first),
                right: constant(second),
            },
        },
    };
    let mut entry = block(TerminatorKind::Switch {
        value: Operand::Copy(place(1)),
        cases: vec![SwitchCase {
            value: 1,
            target: BlockId(1),
        }],
        otherwise: BlockId(2),
    });
    entry.statements.push(compare);
    let mut hit = block(TerminatorKind::Return);
    hit.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(constant(first)),
        },
    });
    let mut miss = block(TerminatorKind::Return);
    miss.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(constant(second)),
        },
    });
    let code = instance::body::Code {
        abi: AbiId(0),
        locals: vec![PTR, LayoutId(1)],
        arg_count: 0,
        blocks: vec![entry, hit, miss],
    };
    colliding.body.kind = instance::body::BodyKind::Function(code);
    let pin = colliding.pin;
    let (body, abis) = verify(colliding, &pin).expect("the colliding allocation verifies");
    generate(body, abis, options())
}

fn check_pointer_constant_capability_boundaries() {
    let thread_local = pointer_record(
        AARCH64_WINDOWS,
        RelocTarget::Symbol(SymbolId(0)),
        0,
        SymbolKind::ThreadLocal,
    )
    .expect_err("an unsupported-target thread-local pointer constant is refused");
    assert_eq!(thread_local.name(), "tls");

    let mut raw = pointer_raw(
        X86_64_LINUX,
        RelocTarget::Alloc(AllocId(0)),
        0,
        SymbolKind::Data,
    );
    raw.body.allocations[0].bytes.resize(8, 0);
    raw.body.allocations[0].relocations = vec![Relocation {
        offset: 0,
        target: RelocTarget::Alloc(AllocId(1)),
        addend: 0,
    }];
    raw.body.allocations.push(Allocation {
        bytes: b"nested".to_vec(),
        align: 1,
        mutable: false,
        relocations: Vec::new(),
    });
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the relocated allocation verifies");
    let record =
        generate(body, abis, options()).expect("a relocated allocation pointer constant lowers");
    assert_eq!(record.sections().len(), 3);
    assert_eq!(record.sections()[2].bytes, b"nested");
    let nested = record
        .relocations()
        .iter()
        .find(|relocation| relocation.section == 1)
        .expect("the allocation relocation exists");
    assert_eq!(record.symbols()[nested.symbol].section, Some(2));
    let bytes = object_bytes(&record);
    object::File::parse(bytes.as_slice()).expect("the emitted function object parses");

    for external_first in [false, true] {
        let collision = colliding_allocation_record(external_first)
            .expect_err("an allocation symbol collision is refused");
        assert_eq!(collision.name(), "unknown");
    }
}

#[test]
fn pointer_constant_capability_boundaries() {
    check_pointer_constant_capability_boundaries();
}
