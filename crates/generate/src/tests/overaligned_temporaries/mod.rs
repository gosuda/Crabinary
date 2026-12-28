//! Over-aligned temporary memory used by transmutes, repeats and aggregates.

use instance::abi::{AbiId, AbiRecord, AbiRecords};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::constant::{AllocId, Allocation, ConstId, ConstValue, Constant};
use instance::key::{OptLevel, Options};
use instance::layout::{Field, Fields, Layout, LayoutId, LayoutTable, Repr, Tail, Variants};
use instance::mir::{CastKind, LocalId, Operand, Place, Projection, ProjectionKind, Rvalue};
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use instance::verify::verify;
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::indirect_memory_arguments::{BIG32, U64, assign, direct_u64, layouts, text_section};
use super::{AARCH64_LINUX, X86_64_LINUX, block, cpu_for_triple, place};
use crate::{CodeRecord, generate};

mod machine;

const OVER_BIG32: LayoutId = LayoutId(5);
const BIG32X2: LayoutId = LayoutId(6);
const STRUCT_BIG32: LayoutId = LayoutId(7);
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const OBJECT_TRIPLES: [&str; 5] = [
    X86_64_LINUX,
    X86_64_WINDOWS,
    AARCH64_LINUX,
    AARCH64_MACOS,
    AARCH64_WINDOWS,
];

fn single_memory_layout(size: u64, align: u64, fields: Fields) -> Layout {
    Layout {
        size,
        align,
        repr: Repr::Memory(Tail::Sized),
        fields,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn over_big32_layout() -> Layout {
    single_memory_layout(
        32,
        32,
        Fields::Offsets(vec![
            Field {
                offset: 0,
                layout: U64,
            },
            Field {
                offset: 8,
                layout: U64,
            },
            Field {
                offset: 16,
                layout: U64,
            },
            Field {
                offset: 24,
                layout: U64,
            },
        ]),
    )
}

fn big32x2_layout() -> Layout {
    single_memory_layout(
        64,
        32,
        Fields::Array {
            element: BIG32,
            stride: 32,
            count: 2,
        },
    )
}

fn struct_big32_layout() -> Layout {
    single_memory_layout(
        32,
        32,
        Fields::Offsets(vec![Field {
            offset: 0,
            layout: BIG32,
        }]),
    )
}

fn overaligned_layouts() -> LayoutTable {
    let mut table = layouts();
    table
        .0
        .extend([over_big32_layout(), big32x2_layout(), struct_big32_layout()]);
    table
}

fn compile_overaligned(
    triple: &str,
    code: Code,
    constants: Vec<Constant>,
    allocations: Vec<Allocation>,
) -> Result<CodeRecord, Capability> {
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: "entry".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: overaligned_layouts(),
        constants,
        allocations,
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
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate over-aligned temporary test")),
        body,
        abis: AbiRecords(vec![empty_abi()]),
    };
    let pin = raw.pin;
    let (verified, abis) = verify(raw, &pin).expect("the over-aligned instance verifies");
    let options = Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: true,
    };
    generate(verified, abis, options)
}

fn memory_constant() -> (Vec<Constant>, Vec<Allocation>) {
    let constants = vec![Constant {
        layout: BIG32,
        value: ConstValue::Indirect {
            alloc: AllocId(0),
            offset: 0,
        },
    }];
    let mut bytes = vec![0; 32];
    bytes[0] = 7;
    let allocations = vec![Allocation {
        bytes,
        align: 32,
        mutable: false,
        relocations: Vec::new(),
    }];
    (constants, allocations)
}

fn empty_abi() -> AbiRecord {
    AbiRecord {
        convention: instance::abi::Convention::Rust,
        args: Vec::new(),
        ret: direct_u64(),
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn field_zero(local: u32, layout: instance::layout::LayoutId) -> Place {
    Place {
        local: LocalId(local),
        projection: vec![Projection {
            kind: ProjectionKind::Field(0),
            layout,
        }],
    }
}

fn array_first_element(local: u32) -> Place {
    Place {
        local: LocalId(local),
        projection: vec![
            Projection {
                kind: ProjectionKind::ConstantIndex {
                    offset: 0,
                    from_end: false,
                },
                layout: BIG32,
            },
            Projection {
                kind: ProjectionKind::ConstantIndex {
                    offset: 0,
                    from_end: false,
                },
                layout: U64,
            },
        ],
    }
}

fn nested_first_element(local: u32, outer: instance::layout::LayoutId) -> Place {
    let mut base = field_zero(local, outer);
    base.projection.push(Projection {
        kind: ProjectionKind::ConstantIndex {
            offset: 0,
            from_end: false,
        },
        layout: U64,
    });
    base
}

fn transmute_instance() -> (Code, Vec<Constant>, Vec<Allocation>) {
    let (constants, allocations) = memory_constant();
    let mut entry = block(TerminatorKind::Return);
    entry.statements = vec![
        assign(
            place(1),
            Rvalue::Cast {
                kind: CastKind::Transmute,
                operand: Operand::Constant(ConstId(0)),
                layout: OVER_BIG32,
            },
        ),
        assign(place(0), Rvalue::Use(Operand::Copy(field_zero(1, U64)))),
    ];
    let code = Code {
        abi: AbiId(0),
        locals: vec![U64, OVER_BIG32],
        arg_count: 0,
        blocks: vec![entry],
    };
    (code, constants, allocations)
}

fn repeat_instance() -> (Code, Vec<Constant>, Vec<Allocation>) {
    let (constants, allocations) = memory_constant();
    let mut entry = block(TerminatorKind::Return);
    entry.statements = vec![
        assign(
            place(1),
            Rvalue::Repeat {
                value: Operand::Constant(ConstId(0)),
                count: 2,
            },
        ),
        assign(place(0), Rvalue::Use(Operand::Copy(array_first_element(1)))),
    ];
    let code = Code {
        abi: AbiId(0),
        locals: vec![U64, BIG32X2],
        arg_count: 0,
        blocks: vec![entry],
    };
    (code, constants, allocations)
}

fn aggregate_instance() -> (Code, Vec<Constant>, Vec<Allocation>) {
    let (constants, allocations) = memory_constant();
    let mut entry = block(TerminatorKind::Return);
    entry.statements = vec![
        assign(
            place(1),
            Rvalue::Aggregate {
                variant: 0,
                union_field: None,
                fields: vec![Operand::Constant(ConstId(0))],
            },
        ),
        assign(
            place(0),
            Rvalue::Use(Operand::Copy(nested_first_element(1, BIG32))),
        ),
    ];
    let code = Code {
        abi: AbiId(0),
        locals: vec![U64, STRUCT_BIG32],
        arg_count: 0,
        blocks: vec![entry],
    };
    (code, constants, allocations)
}

fn compile_instance(
    triple: &str,
    instance: (Code, Vec<Constant>, Vec<Allocation>),
) -> crate::CodeRecord {
    let (code, constants, allocations) = instance;
    compile_overaligned(triple, code, constants, allocations)
        .expect("over-aligned temporary memory lowers")
}

fn check_over_aligned_transmute_lowers() {
    for triple in OBJECT_TRIPLES {
        let record = compile_instance(triple, transmute_instance());
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(machine::x86_copying_temp_is_aligned(&text));
        }
    }
}

fn check_over_aligned_repeat_lowers() {
    for triple in OBJECT_TRIPLES {
        let record = compile_instance(triple, repeat_instance());
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(machine::x86_repeat_temp_is_aligned(&text));
        }
    }
}

fn check_over_aligned_aggregate_lowers() {
    for triple in OBJECT_TRIPLES {
        let record = compile_instance(triple, aggregate_instance());
        let text = text_section(&record);
        assert_ne!(text.len(), 0);
        if triple == X86_64_LINUX {
            assert!(machine::x86_copying_temp_is_aligned(&text));
        }
    }
}

#[test]
fn over_aligned_transmute_lowers() {
    check_over_aligned_transmute_lowers();
}

#[test]
fn over_aligned_repeat_lowers() {
    check_over_aligned_repeat_lowers();
}

#[test]
fn over_aligned_aggregate_lowers() {
    check_over_aligned_aggregate_lowers();
}
