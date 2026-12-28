//! Verifier checks for `StatementKind::CopyNonOverlapping`.

use super::seed;
use crate::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use crate::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use crate::constant::{ConstId, ConstScalar, ConstValue, Constant};
use crate::layout::{Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants};
use crate::mir::{
    Block, LocalId, Operand, Place, Projection, ProjectionKind, Statement, StatementKind,
};
use crate::record::RawInstance;
use crate::terminator::{Terminator, TerminatorKind};
use crate::verify::{VerifyError, verify};

const U32: LayoutId = LayoutId(0);
const I32: LayoutId = LayoutId(1);
const F32: LayoutId = LayoutId(2);
const U8: LayoutId = LayoutId(3);
const U64: LayoutId = LayoutId(4);
const I64: LayoutId = LayoutId(5);
const U128: LayoutId = LayoutId(6);
const F64: LayoutId = LayoutId(7);
const UNIT: LayoutId = LayoutId(8);
const SLICE_Z: LayoutId = LayoutId(9);
const SLICE_P: LayoutId = LayoutId(10);
const DYN_Z: LayoutId = LayoutId(11);
const DYN_P: LayoutId = LayoutId(12);
const BYTES4: LayoutId = LayoutId(13);
const VEC4: LayoutId = LayoutId(14);
const U32_DUP: LayoutId = LayoutId(15);
const P_U32: LayoutId = LayoutId(16);
const P_U32_DUP: LayoutId = LayoutId(17);
const P_I32: LayoutId = LayoutId(18);
const P_F32: LayoutId = LayoutId(19);
const P_U8: LayoutId = LayoutId(20);
const P_UNIT: LayoutId = LayoutId(21);
const P_BYTES4: LayoutId = LayoutId(22);
const P_SLICE_Z: LayoutId = LayoutId(23);
const P_SLICE_P: LayoutId = LayoutId(24);
const P_DYN_Z: LayoutId = LayoutId(25);
const P_DYN_P: LayoutId = LayoutId(26);
const P_NONE: LayoutId = LayoutId(27);
const INT_PTR: LayoutId = LayoutId(28);
const WIDE_S: LayoutId = LayoutId(29);
const MEM_PTR: LayoutId = LayoutId(30);
const P_PU32: LayoutId = LayoutId(31);
const WIDE_D: LayoutId = LayoutId(32);
const P_WDYN: LayoutId = LayoutId(33);
const P_VEC4: LayoutId = LayoutId(34);
const P32_U32: LayoutId = LayoutId(35);
const P16_U32: LayoutId = LayoutId(36);

fn single() -> Variants {
    Variants::Single {
        index: 0,
        discriminant: 0,
    }
}

fn scalar(size: u64, repr: Scalar, pointee: Option<LayoutId>) -> Layout {
    Layout {
        size,
        align: size,
        repr: Repr::Scalar(repr),
        fields: Fields::Primitive,
        variants: single(),
        pointee,
    }
}

fn memory(size: u64, align: u64, tail: Tail, fields: Fields, pointee: Option<LayoutId>) -> Layout {
    Layout {
        size,
        align,
        repr: Repr::Memory(tail),
        fields,
        variants: single(),
        pointee,
    }
}

fn pair(a: Scalar, b: Scalar, pointee: LayoutId) -> Layout {
    Layout {
        size: 16,
        align: 8,
        repr: Repr::ScalarPair(a, b),
        fields: Fields::Primitive,
        variants: single(),
        pointee: Some(pointee),
    }
}

fn int(bits: u16, signed: bool) -> Scalar {
    Scalar::Int { bits, signed }
}

fn ptr(pointee: LayoutId) -> Layout {
    scalar(8, Scalar::Pointer, Some(pointee))
}

fn array(element: LayoutId, count: u64) -> Fields {
    Fields::Array {
        element,
        stride: 1,
        count,
    }
}

fn field(offset: u64, layout: LayoutId) -> Field {
    Field { offset, layout }
}

fn layouts() -> LayoutTable {
    let slice_prefix = Fields::Offsets(vec![field(0, U32), field(4, SLICE_Z)]);
    let dyn_prefix = Fields::Offsets(vec![field(0, U64), field(8, DYN_Z)]);
    let vec_u32 = Layout {
        size: 16,
        align: 16,
        repr: Repr::Vector {
            element: int(32, false),
            count: 4,
        },
        fields: Fields::Primitive,
        variants: single(),
        pointee: None,
    };
    LayoutTable(vec![
        scalar(4, int(32, false), None),
        scalar(4, int(32, true), None),
        scalar(4, Scalar::Float { bits: 32 }, None),
        scalar(1, int(8, false), None),
        scalar(8, int(64, false), None),
        scalar(8, int(64, true), None),
        scalar(16, int(128, false), None),
        scalar(8, Scalar::Float { bits: 64 }, None),
        memory(0, 1, Tail::Sized, Fields::Primitive, None),
        memory(0, 1, Tail::Slice, array(U8, 0), None),
        memory(4, 4, Tail::Slice, slice_prefix, None),
        memory(0, 1, Tail::TraitObject, Fields::Primitive, None),
        memory(8, 8, Tail::TraitObject, dyn_prefix, None),
        memory(4, 1, Tail::Sized, array(U8, 4), None),
        vec_u32,
        scalar(4, int(32, false), None),
        ptr(U32),
        ptr(U32_DUP),
        ptr(I32),
        ptr(F32),
        ptr(U8),
        ptr(UNIT),
        ptr(BYTES4),
        ptr(SLICE_Z),
        ptr(SLICE_P),
        ptr(DYN_Z),
        ptr(DYN_P),
        scalar(8, Scalar::Pointer, None),
        scalar(8, int(64, false), Some(U32)),
        pair(Scalar::Pointer, int(64, false), SLICE_Z),
        memory(8, 8, Tail::Sized, Fields::Primitive, Some(U32)),
        ptr(P_U32),
        pair(Scalar::Pointer, Scalar::Pointer, DYN_Z),
        ptr(P_WDYN),
        ptr(VEC4),
        scalar(4, Scalar::Pointer, Some(U32)),
        scalar(16, Scalar::Pointer, Some(U32)),
    ])
}

fn arg(layout: LayoutId) -> ArgAbi {
    ArgAbi {
        layout,
        mode: PassMode::Direct(Extension::None),
    }
}

fn raw_copy(
    src_layout: LayoutId,
    dst_layout: LayoutId,
    count_layout: LayoutId,
    source: Operand,
    destination: Operand,
    count: Operand,
) -> RawInstance {
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![arg(src_layout), arg(dst_layout), arg(count_layout)],
        ret: arg(UNIT),
        variadic: false,
        fixed_count: 3,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let statement = Statement {
        loc: seed::LOC,
        kind: StatementKind::CopyNonOverlapping {
            source,
            destination,
            count,
        },
    };
    let block = Block {
        statements: vec![statement],
        terminator: Terminator {
            loc: seed::LOC,
            kind: TerminatorKind::Return,
        },
        cleanup: false,
    };
    let code = Code {
        abi: AbiId(0),
        locals: vec![UNIT, src_layout, dst_layout, count_layout],
        arg_count: 3,
        blocks: vec![block],
    };
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: "copy_case".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: layouts(),
        constants: vec![Constant {
            layout: U64,
            value: ConstValue::Scalar(ConstScalar::Int(2)),
        }],
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: "/workspace".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: "x86_64-unknown-linux-gnu".to_owned(),
            cpu: "x86-64".to_owned(),
            features: vec!["sse2".to_owned()],
            pic: true,
        },
    };
    RawInstance {
        pin: seed::pin(),
        body,
        abis: AbiRecords(vec![abi]),
    }
}

fn copy_verdict(src: LayoutId, dst: LayoutId, count: LayoutId) -> Option<VerifyError> {
    let raw = raw_copy(
        src,
        dst,
        count,
        Operand::Copy(seed::place(1)),
        Operand::Copy(seed::place(2)),
        Operand::Copy(seed::place(3)),
    );
    verify(raw, &seed::pin()).err()
}

fn assert_mismatches(cases: &[(&str, LayoutId, LayoutId, LayoutId, LayoutId)]) {
    for &(label, src, dst, count, bad) in cases {
        assert_eq!(
            copy_verdict(src, dst, count),
            Some(VerifyError::TypeMismatch { destination: bad }),
            "{label}"
        );
    }
}

fn check_non_pointer_operands_are_rejected() {
    assert_mismatches(&[
        ("src_int_no_pointee", U64, P_U32, U64, U64),
        ("dst_int_forged_pointee", P_U32, INT_PTR, U64, INT_PTR),
        ("src_fn_ptr_none_pointee", P_NONE, P_U32, U64, P_NONE),
        ("dst_fn_ptr_none_pointee", P_U32, P_NONE, U64, P_NONE),
        ("wide_ptr_slice", WIDE_S, WIDE_S, U64, WIDE_S),
        ("memory_forged_pointee", MEM_PTR, P_U32, U64, MEM_PTR),
        ("ptr_size_16", P16_U32, P16_U32, U64, P16_U32),
    ]);
}

fn check_unsized_pointees_are_rejected() {
    assert_mismatches(&[
        ("slice_zst", P_SLICE_Z, P_SLICE_Z, U64, P_SLICE_Z),
        ("slice_prefix", P_SLICE_P, P_SLICE_P, U64, P_SLICE_P),
        ("dyn_zst", P_DYN_Z, P_DYN_Z, U64, P_DYN_Z),
        ("dyn_prefix", P_DYN_P, P_DYN_P, U64, P_DYN_P),
        ("dest_slice_prefix", P_U32, P_SLICE_P, U64, P_SLICE_P),
        ("dest_dyn_prefix", P_U32, P_DYN_P, U64, P_DYN_P),
        ("source_slice_prefix", P_SLICE_P, P_U32, U64, P_SLICE_P),
        ("source_dyn_prefix", P_DYN_P, P_U32, U64, P_DYN_P),
    ]);
}

fn check_mismatched_pointees_are_rejected() {
    assert_mismatches(&[
        ("size_mismatch", P_U8, P_U32, U64, U32),
        ("zst_mismatch", P_UNIT, P_U32, U64, U32),
        ("same_size_signedness", P_U32, P_I32, U64, I32),
        ("same_size_float", P_U32, P_F32, U64, F32),
        ("same_size_array", P_U32, P_BYTES4, U64, BYTES4),
        ("ptr_bytes_mismatch", P32_U32, P_U32, U64, P_U32),
    ]);
}

fn check_invalid_count_types_are_rejected() {
    assert_mismatches(&[
        ("count_signed_i64", P_U32, P_U32, I64, I64),
        ("count_wrong_width_u32", P_U32, P_U32, U32, U32),
        ("count_wrong_width_u128", P_U32, P_U32, U128, U128),
        ("count_float", P_U32, P_U32, F64, F64),
        ("count_pointer", P_U32, P_U32, P_U32, P_U32),
        ("count_unit", P_U32, P_U32, UNIT, UNIT),
        ("count_pair", P_U32, P_U32, WIDE_D, WIDE_D),
        ("count_u64_for_ptr32", P32_U32, P32_U32, U64, U64),
    ]);
}

fn check_invalid_operand_layout_is_rejected() {
    let bad_source = Operand::Copy(Place {
        local: LocalId(1),
        projection: vec![Projection {
            kind: ProjectionKind::Deref,
            layout: LayoutId(99),
        }],
    });
    let raw = raw_copy(
        P_U32,
        P_U32,
        U64,
        bad_source,
        Operand::Copy(seed::place(2)),
        Operand::Copy(seed::place(3)),
    );
    assert_eq!(
        verify(raw, &seed::pin()).err(),
        Some(VerifyError::Layout(LayoutId(99)))
    );
}

fn check_valid_sized_copies_verify() {
    let cases = [
        ("sized_u32", P_U32, P_U32, U64),
        ("sized_zst", P_UNIT, P_UNIT, U64),
        ("distinct_id_equal_leaf", P_U32, P_U32_DUP, U64),
        ("ptr_to_thin_ptr", P_PU32, P_PU32, U64),
        ("ptr_to_wide_ptr", P_WDYN, P_WDYN, U64),
        ("ptr_to_vector", P_VEC4, P_VEC4, U64),
        ("ptr32_count_u32", P32_U32, P32_U32, U32),
    ];
    for (label, src, dst, count) in cases {
        assert_eq!(copy_verdict(src, dst, count), None, "{label}");
    }
    for (label, count_op) in [
        ("count_move", Operand::Move(seed::place(3))),
        ("count_constant", Operand::Constant(ConstId(0))),
    ] {
        let raw = raw_copy(
            P_U32,
            P_U32,
            U64,
            Operand::Copy(seed::place(1)),
            Operand::Copy(seed::place(2)),
            count_op,
        );
        assert_eq!(verify(raw, &seed::pin()).err(), None, "{label}");
    }
}

#[test]
fn rejects_non_pointer_operands() {
    check_non_pointer_operands_are_rejected();
}

#[test]
fn rejects_unsized_pointees() {
    check_unsized_pointees_are_rejected();
}

#[test]
fn rejects_mismatched_pointees() {
    check_mismatched_pointees_are_rejected();
}

#[test]
fn rejects_invalid_count_types() {
    check_invalid_count_types_are_rejected();
}

#[test]
fn rejects_invalid_operand_layout() {
    check_invalid_operand_layout_is_rejected();
}

#[test]
fn accepts_valid_sized_copies() {
    check_valid_sized_copies_verify();
}
