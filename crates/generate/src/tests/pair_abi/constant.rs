use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::constant::{
    AllocId, Allocation, ConstId, ConstValue, Constant, RelocTarget, Relocation,
};
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::super::{LOC, X86_64_LINUX, block, cpu_for_triple, object_bytes, options, place};
use super::{PAIR64, RDI, RSI, dataflow, pair_layouts, text_bytes};
use crate::{CodeRecord, generate};

fn pair64_arg() -> ArgAbi {
    ArgAbi {
        layout: PAIR64,
        mode: PassMode::Pair(Extension::None, Extension::None),
    }
}

fn pair64_abi(args: Vec<ArgAbi>, fixed_count: u32) -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        args,
        ret: pair64_arg(),
        variadic: false,
        fixed_count,
        can_unwind: false,
    }
}

fn constant_pair_code() -> Code {
    let call_block = block(TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(1),
        },
        args: vec![Operand::Constant(ConstId(0))],
        destination: place(1),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    let mut return_block = block(TerminatorKind::Return);
    return_block.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Copy(place(1))),
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![PAIR64, PAIR64],
        arg_count: 0,
        blocks: vec![call_block, return_block],
    }
}

fn constant_pair_raw(triple: &str) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(constant_pair_code()),
        symbol: "pairconstcaller".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: pair_layouts(),
        constants: vec![Constant {
            layout: PAIR64,
            value: ConstValue::Indirect {
                alloc: AllocId(0),
                offset: 0,
            },
        }],
        allocations: vec![Allocation {
            bytes: [7u64.to_le_bytes(), 9u64.to_le_bytes()].concat(),
            align: 8,
            mutable: false,
            relocations: Vec::new(),
        }],
        symbols: vec![Symbol {
            name: "pairconstcallee".to_owned(),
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
        pin: Pin::new(Digest::of(b"crab generate scalar-pair constant test")),
        body,
        abis: AbiRecords(vec![
            pair64_abi(Vec::new(), 0),
            pair64_abi(vec![pair64_arg()], 1),
        ]),
    }
}

fn constant_pair_record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = constant_pair_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the indirect scalar-pair instance verifies");
    generate(body, abis, options())
}

pub(super) fn check_indirect_pair_constant_reaches_call_arguments_in_order() {
    let record = constant_pair_record(X86_64_LINUX)
        .expect("an indirect numeric scalar-pair constant lowers");
    let text = text_bytes(&object_bytes(&record));
    assert!(
        dataflow::x64_pair_constants_are_ordered(&text, RDI, RSI),
        "constant pair words do not reach the oracle argument registers in order: {text:02x?}"
    );
}

pub(super) fn check_relocated_indirect_pair_constant_is_a_typed_refusal() {
    let mut raw = constant_pair_raw(X86_64_LINUX);
    raw.body.allocations[0].relocations.push(Relocation {
        offset: 0,
        target: RelocTarget::Alloc(AllocId(0)),
        addend: 0,
    });
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the relocated scalar-pair instance verifies");
    let capability =
        generate(body, abis, options()).expect_err("a relocated indirect pair constant is refused");
    assert_eq!(capability.name(), "core");
}

pub(super) fn check_truncated_indirect_pair_constant_is_a_typed_refusal() {
    let mut raw = constant_pair_raw(X86_64_LINUX);
    raw.body.constants[0].value = ConstValue::Indirect {
        alloc: AllocId(0),
        offset: 1,
    };
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the truncated scalar-pair instance verifies");
    let capability =
        generate(body, abis, options()).expect_err("a truncated indirect pair constant is refused");
    assert_eq!(capability.name(), "core");
}
