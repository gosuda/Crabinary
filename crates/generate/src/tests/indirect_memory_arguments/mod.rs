//! Pointer-indirect sized-memory argument lowering tests.

use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::constant::{Allocation, ConstId, ConstScalar, ConstValue, Constant};
use instance::key::{OptLevel, Options};
use instance::layout::{Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants};
use instance::mir::{
    BlockId, LocalId, Operand, Place, Projection, ProjectionKind, Rvalue, Statement, StatementKind,
};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::read::ObjectSection;
use object::{Object, SectionKind};
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{AARCH64_LINUX, LOC, X86_64_LINUX, block, cpu_for_triple, object_bytes, place};
use crate::{CodeRecord, generate};

mod abi;
mod forwarding;
mod large_constants;
mod stack;
mod stack_padding;
mod x86;

pub(super) const U64: LayoutId = LayoutId(0);
pub(super) const BIG: LayoutId = LayoutId(1);
pub(super) const U128: LayoutId = LayoutId(2);
pub(super) const BIG32: LayoutId = LayoutId(3);
const BIG128: LayoutId = LayoutId(4);

fn checked_options() -> Options {
    Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: true,
    }
}

fn u64_layout() -> Layout {
    Layout {
        size: 8,
        align: 8,
        repr: Repr::Scalar(Scalar::Int {
            bits: 64,
            signed: false,
        }),
        fields: instance::layout::Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn u128_layout() -> Layout {
    Layout {
        size: 16,
        align: 16,
        repr: Repr::Scalar(Scalar::Int {
            bits: 128,
            signed: false,
        }),
        fields: instance::layout::Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn big_layout() -> Layout {
    Layout {
        size: 32,
        align: 8,
        repr: Repr::Memory(Tail::Sized),
        fields: instance::layout::Fields::Array {
            element: U64,
            stride: 8,
            count: 4,
        },
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn big32_layout() -> Layout {
    Layout {
        align: 32,
        ..big_layout()
    }
}

fn big128_layout() -> Layout {
    Layout {
        size: 128,
        fields: instance::layout::Fields::Array {
            element: U64,
            stride: 8,
            count: 16,
        },
        ..big_layout()
    }
}

pub(super) fn layouts() -> LayoutTable {
    LayoutTable(vec![
        u64_layout(),
        big_layout(),
        u128_layout(),
        big32_layout(),
        big128_layout(),
    ])
}

pub(super) fn assign(target: Place, value: Rvalue) -> Statement {
    Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: target,
            value,
        },
    }
}

pub(super) fn direct_u64() -> ArgAbi {
    ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    }
}

pub(super) fn indirect(layout: LayoutId) -> ArgAbi {
    ArgAbi {
        layout,
        mode: PassMode::Indirect {
            stack_align: None,
            unsized_meta: false,
        },
    }
}

pub(super) fn compile(
    triple: &str,
    code: Code,
    constants: Vec<Constant>,
    abis: Vec<AbiRecord>,
    symbols: Vec<Symbol>,
) -> Result<CodeRecord, Capability> {
    compile_with_allocations(triple, code, constants, abis, symbols, Vec::new())
}

fn compile_with_allocations(
    triple: &str,
    code: Code,
    constants: Vec<Constant>,
    abis: Vec<AbiRecord>,
    symbols: Vec<Symbol>,
    allocations: Vec<Allocation>,
) -> Result<CodeRecord, Capability> {
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: "entry".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: layouts(),
        constants,
        allocations,
        symbols,
        comp_dir: ".".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate indirect memory argument test")),
        body,
        abis: AbiRecords(abis),
    };
    let pin = raw.pin;
    let (verified, abis) = verify(raw, &pin).expect("the indirect-memory instance verifies");
    generate(verified, abis, checked_options())
}

pub(super) fn text_section(record: &CodeRecord) -> Vec<u8> {
    let bytes = object_bytes(record);
    let parsed = object::File::parse(bytes.as_slice()).expect("the generated object parses");
    let section = parsed
        .sections()
        .find(|sec| sec.kind() == SectionKind::Text)
        .expect("the object contains a text section");
    section.data().expect("the text section has data").to_vec()
}

pub(super) fn first_element(local: u32) -> Place {
    Place {
        local: LocalId(local),
        projection: vec![Projection {
            kind: ProjectionKind::ConstantIndex {
                offset: 0,
                from_end: false,
            },
            layout: U64,
        }],
    }
}

fn indirect_memory_argument_instance() -> (Code, Vec<Constant>, Vec<AbiRecord>) {
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![indirect_big()],
        ret: direct_u64(),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let first = first_element(1);
    let mut entry = block(TerminatorKind::Return);
    entry.statements = vec![
        assign(place(0), Rvalue::Use(Operand::Copy(first.clone()))),
        assign(first, Rvalue::Use(Operand::Constant(ConstId(0)))),
    ];
    let constants = vec![Constant {
        layout: U64,
        value: ConstValue::Scalar(ConstScalar::Int(42)),
    }];
    let code = Code {
        abi: AbiId(0),
        locals: vec![U64, BIG],
        arg_count: 1,
        blocks: vec![entry],
    };
    (code, constants, vec![abi])
}

fn indirect_big() -> ArgAbi {
    indirect(BIG)
}

fn forward_indirect_memory_call_instance_for(
    layout: LayoutId,
) -> (Code, Vec<Constant>, Vec<AbiRecord>, Vec<Symbol>) {
    let outer = AbiRecord {
        convention: Convention::Rust,
        args: vec![indirect(layout)],
        ret: direct_u64(),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let callee = AbiRecord {
        convention: Convention::Rust,
        args: vec![indirect(layout)],
        ret: direct_u64(),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let call = block(TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(1),
        },
        args: vec![Operand::Copy(place(1))],
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    let code = Code {
        abi: AbiId(0),
        locals: vec![U64, layout],
        arg_count: 1,
        blocks: vec![call, block(TerminatorKind::Return)],
    };
    let symbols = vec![Symbol {
        name: "indirect_callee".to_owned(),
        kind: SymbolKind::Function,
        weak: false,
    }];
    (code, Vec::new(), vec![outer, callee], symbols)
}

fn indirect_memory_call_instance() -> (Code, Vec<Constant>, Vec<AbiRecord>, Vec<Symbol>) {
    indirect_memory_call_instance_for(BIG)
}

fn indirect_memory_call_instance_for(
    layout: LayoutId,
) -> (Code, Vec<Constant>, Vec<AbiRecord>, Vec<Symbol>) {
    let outer = AbiRecord {
        convention: Convention::Rust,
        args: Vec::new(),
        ret: direct_u64(),
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let callee = AbiRecord {
        convention: Convention::Rust,
        args: vec![indirect(layout)],
        ret: direct_u64(),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let mut call = block(TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(1),
        },
        args: vec![Operand::Copy(place(1))],
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    call.statements.push(assign(
        place(1),
        Rvalue::Repeat {
            value: Operand::Constant(ConstId(0)),
            count: 4,
        },
    ));
    let constants = vec![Constant {
        layout: U64,
        value: ConstValue::Scalar(ConstScalar::Int(7)),
    }];
    let code = Code {
        abi: AbiId(0),
        locals: vec![U64, layout],
        arg_count: 0,
        blocks: vec![call, block(TerminatorKind::Return)],
    };
    let symbols = vec![Symbol {
        name: "indirect_callee".to_owned(),
        kind: SymbolKind::Function,
        weak: false,
    }];
    (code, constants, vec![outer, callee], symbols)
}

fn check_indirect_memory_arguments_use_input_memory_on_x86() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let (code, constants, abis) = indirect_memory_argument_instance();
        let record = compile(triple, code, constants, abis, Vec::new())
            .expect("a pointer-indirect memory argument lowers");
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(x86::uses_indirect_input_as_argument_memory(&text));
        }
    }
}

fn check_indirect_memory_calls_copy_to_a_distinct_temporary() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let (code, constants, abis, symbols) = indirect_memory_call_instance();
        let record = compile(triple, code, constants, abis, symbols)
            .expect("a pointer-indirect memory call lowers");
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(x86::copies_call_argument_to_distinct_temporary(&text));
        }
    }
}

#[test]
fn indirect_memory_arguments_use_input_memory_on_x86() {
    check_indirect_memory_arguments_use_input_memory_on_x86();
}

#[test]
fn indirect_memory_calls_copy_to_a_distinct_temporary() {
    check_indirect_memory_calls_copy_to_a_distinct_temporary();
}
