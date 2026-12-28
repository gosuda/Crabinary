use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::key::{OptLevel, Options};
use instance::layout::{
    Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, TagEncoding, Tail, Variant,
    Variants,
};
use instance::mir::{
    BinaryOp, BlockId, CastKind, LocalId, Operand, Place, Projection, ProjectionKind, Rvalue,
    Statement, StatementKind, UnaryOp,
};
use instance::record::RawInstance;
use instance::terminator::{SwitchCase, TerminatorKind};
use instance::verify::verify;
use object::read::ObjectSection;
use object::{Object, SectionKind};
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{
    AARCH64_LINUX, LOC, U32, X86_64_LINUX, block, cpu_for_triple, layout, object_bytes, place,
};
use crate::{CodeRecord, generate};

const BOOL: LayoutId = LayoutId(1);
const USIZE: LayoutId = LayoutId(2);
const PTR_U32: LayoutId = LayoutId(3);
const OVERFLOW_PAIR: LayoutId = LayoutId(4);
const ARRAY4: LayoutId = LayoutId(5);
const SLICE_U32: LayoutId = LayoutId(6);
const WIDE_SLICE_PTR: LayoutId = LayoutId(7);
const NICHE_OPT_BOOL: LayoutId = LayoutId(8);
const NICHE_SOME_VAR: LayoutId = LayoutId(9);
const NICHE_NONE_VAR: LayoutId = LayoutId(10);

fn checked_options() -> Options {
    Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: true,
    }
}

fn int_scalar(bits: u16) -> Scalar {
    Scalar::Int {
        bits,
        signed: false,
    }
}

fn single_layout(
    size: u64,
    align: u64,
    repr: Repr,
    fields: Fields,
    pointee: Option<LayoutId>,
) -> Layout {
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

fn prim_scalar_layout(size: u64, repr: Scalar, pointee: Option<LayoutId>) -> Layout {
    single_layout(size, size, Repr::Scalar(repr), Fields::Primitive, pointee)
}

fn field_entry(offset: u64, field_layout: LayoutId) -> Field {
    Field {
        offset,
        layout: field_layout,
    }
}

fn array_fields(element: LayoutId, stride: u64, count: u64) -> Fields {
    Fields::Array {
        element,
        stride,
        count,
    }
}

fn aggregate_layouts() -> LayoutTable {
    let pair_repr = Repr::ScalarPair(int_scalar(32), int_scalar(8));
    let pair_fields = Fields::Offsets(vec![field_entry(0, U32), field_entry(4, BOOL)]);
    let pair = single_layout(8, 4, pair_repr, pair_fields, None);
    let array4 = single_layout(
        16,
        4,
        Repr::Memory(Tail::Sized),
        array_fields(U32, 4, 4),
        None,
    );
    let slice_u32 = single_layout(
        0,
        4,
        Repr::Memory(Tail::Slice),
        array_fields(U32, 4, 0),
        None,
    );
    let wide_ptr = single_layout(
        16,
        8,
        Repr::ScalarPair(Scalar::Pointer, int_scalar(64)),
        Fields::Primitive,
        Some(SLICE_U32),
    );
    let some_fields = Fields::Offsets(vec![field_entry(0, BOOL)]);
    let some_var = single_layout(1, 1, Repr::Scalar(int_scalar(8)), some_fields, None);
    let none_var = single_layout(
        1,
        1,
        Repr::Scalar(int_scalar(8)),
        Fields::Offsets(Vec::new()),
        None,
    );
    LayoutTable(vec![
        layout(),
        prim_scalar_layout(1, int_scalar(8), None),
        prim_scalar_layout(8, int_scalar(64), None),
        prim_scalar_layout(8, Scalar::Pointer, Some(U32)),
        pair,
        array4,
        slice_u32,
        wide_ptr,
        niche_opt_bool_layout(),
        some_var,
        none_var,
    ])
}

fn niche_opt_bool_layout() -> Layout {
    let none = Variant {
        layout: NICHE_NONE_VAR,
        discriminant: 0,
    };
    let some = Variant {
        layout: NICHE_SOME_VAR,
        discriminant: 1,
    };
    Layout {
        size: 1,
        align: 1,
        repr: Repr::Scalar(int_scalar(8)),
        fields: Fields::Offsets(Vec::new()),
        variants: Variants::Multiple {
            tag: int_scalar(8),
            tag_offset: 0,
            encoding: TagEncoding::Niche {
                untagged: 1,
                first: 0,
                last: 0,
                niche_start: 2,
            },
            variants: vec![none, some],
        },
        pointee: None,
    }
}

fn assign(target_place: Place, value: Rvalue) -> Statement {
    Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: target_place,
            value,
        },
    }
}

fn step(kind: ProjectionKind, target: LayoutId) -> Projection {
    Projection {
        kind,
        layout: target,
    }
}

fn projected(local: u32, steps: Vec<Projection>) -> Place {
    Place {
        local: LocalId(local),
        projection: steps,
    }
}

fn cast_local(dest: u32, kind: CastKind, src: u32, target: LayoutId) -> Statement {
    assign(
        place(dest),
        Rvalue::Cast {
            kind,
            operand: Operand::Copy(place(src)),
            layout: target,
        },
    )
}

fn build_aggregate_slice_and_niche_code() -> (Code, Vec<Constant>, AbiRecord) {
    let u32_arg = ArgAbi {
        layout: U32,
        mode: PassMode::Direct(Extension::None),
    };
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![u32_arg.clone()],
        ret: u32_arg,
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let mut b0 = block(TerminatorKind::Switch {
        value: Operand::Copy(place(8)),
        cases: vec![SwitchCase {
            value: 1,
            target: BlockId(1),
        }],
        otherwise: BlockId(2),
    });
    b0.statements = first_block_statements();
    let tail_idx = ProjectionKind::ConstantIndex {
        offset: 1,
        from_end: true,
    };
    let deref_slice = step(ProjectionKind::Deref, SLICE_U32);
    let slice_last = projected(5, vec![deref_slice, step(tail_idx, U32)]);
    let mut b1 = block(TerminatorKind::Return);
    b1.statements.push(assign(
        place(0),
        Rvalue::Binary {
            op: BinaryOp::Add,
            left: Operand::Copy(place(6)),
            right: Operand::Copy(slice_last),
        },
    ));
    let mut b2 = block(TerminatorKind::Return);
    let c0_op = Operand::Constant(ConstId(0));
    b2.statements.push(assign(place(0), Rvalue::Use(c0_op)));
    let c0 = Constant {
        layout: U32,
        value: ConstValue::Scalar(ConstScalar::Int(3)),
    };
    let code = Code {
        abi: AbiId(0),
        locals: vec![
            U32,
            U32,
            OVERFLOW_PAIR,
            ARRAY4,
            PTR_U32,
            WIDE_SLICE_PTR,
            U32,
            NICHE_OPT_BOOL,
            USIZE,
            USIZE,
        ],
        arg_count: 1,
        blocks: vec![b0, b1, b2],
    };
    (code, vec![c0], abi)
}

fn first_block_statements() -> Vec<Statement> {
    let pair_sum = projected(2, vec![step(ProjectionKind::Field(0), U32)]);
    let pair_flag = projected(2, vec![step(ProjectionKind::Field(1), BOOL)]);
    let elem0_kind = ProjectionKind::ConstantIndex {
        offset: 0,
        from_end: false,
    };
    let arr_elem0 = projected(3, vec![step(elem0_kind, U32)]);
    let sub_kind = ProjectionKind::Subslice {
        from: 1,
        to: 1,
        from_end: true,
    };
    let arr_subslice = projected(3, vec![step(sub_kind, SLICE_U32)]);
    vec![
        assign(
            place(2),
            Rvalue::Binary {
                op: BinaryOp::AddWithOverflow,
                left: Operand::Copy(place(1)),
                right: Operand::Constant(ConstId(0)),
            },
        ),
        assign(
            place(3),
            Rvalue::Repeat {
                value: Operand::Copy(pair_sum),
                count: 4,
            },
        ),
        assign(place(4), Rvalue::AddressOf(arr_elem0)),
        assign(place(5), Rvalue::AddressOf(arr_subslice)),
        assign(
            place(9),
            Rvalue::Unary {
                op: UnaryOp::PtrMetadata,
                operand: Operand::Copy(place(5)),
            },
        ),
        cast_local(4, CastKind::PtrToPtr, 5, PTR_U32),
        cast_local(6, CastKind::IntToInt, 9, U32),
        assign(
            place(7),
            Rvalue::Aggregate {
                variant: 1,
                union_field: None,
                fields: vec![Operand::Copy(pair_flag)],
            },
        ),
        Statement {
            loc: LOC,
            kind: StatementKind::SetDiscriminant {
                place: place(7),
                variant: 1,
            },
        },
        assign(place(8), Rvalue::Discriminant(place(7))),
    ]
}

fn compile_aggregate_case(triple: &str) -> Result<CodeRecord, Capability> {
    let (code, constants, abi) = build_aggregate_slice_and_niche_code();
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: "aggregate_entry".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: aggregate_layouts(),
        constants,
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
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate aggregate enum test")),
        body,
        abis: AbiRecords(vec![abi]),
    };
    let pin = raw.pin;
    let (verified, abis) = verify(raw, &pin).expect("the aggregate-enum instance verifies");
    generate(verified, abis, checked_options())
}

fn check_aggregates_projections_slices_and_niche_enums_lower() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let record = compile_aggregate_case(triple)
            .expect("aggregates, slices, repeat, overflow pair and niche enum lower");
        let bytes = object_bytes(&record);
        let parsed = object::File::parse(bytes.as_slice()).expect("the emitted object parses");
        let text = parsed
            .sections()
            .find(|sec| sec.kind() == SectionKind::Text)
            .expect("the object contains a text section");
        assert_ne!(text.data().expect("text data").len(), 0);
    }
}

#[test]
fn aggregates_projections_slices_and_niche_enums_lower() {
    check_aggregates_projections_slices_and_niche_enums_lower();
}
