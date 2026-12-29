use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::layout::{
    Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants,
};
use instance::mir::{Block, Operand};
use instance::record::RawInstance;
use instance::terminator::{Callee, Terminator, TerminatorKind, UnwindAction};
use instance::verify::verify;
use receipt::capability::{Capability, capability_for_generate_construct};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{LOC, X86_64_LINUX, options, place};
use crate::generate;

const U8: LayoutId = LayoutId(0);
const U16: LayoutId = LayoutId(1);
const U64: LayoutId = LayoutId(2);
const SLICE_U16: LayoutId = LayoutId(3);
const PACKED_DST: LayoutId = LayoutId(4);
const UNPACKED_DST: LayoutId = LayoutId(5);
const WIDE_PACKED: LayoutId = LayoutId(6);
const WIDE_UNPACKED: LayoutId = LayoutId(7);
const ARRAY_U16: LayoutId = LayoutId(8);
const SIZED_PACKED: LayoutId = LayoutId(9);
const PACKED_OFFSET_ONLY: LayoutId = LayoutId(10);
const PACKED_ALIGN_ONLY: LayoutId = LayoutId(11);
const WIDE_PACKED_OFFSET: LayoutId = LayoutId(12);
const WIDE_PACKED_ALIGN: LayoutId = LayoutId(13);

fn variants() -> Variants {
    Variants::Single {
        index: 0,
        discriminant: 0,
    }
}

fn scalar_layout(bits: u16, size: u64, align: u64) -> Layout {
    Layout {
        size,
        align,
        repr: Repr::Scalar(Scalar::Int {
            bits,
            signed: false,
        }),
        fields: Fields::Primitive,
        variants: variants(),
        pointee: None,
    }
}

fn memory_layout(size: u64, align: u64, tail: Tail, fields: Fields) -> Layout {
    Layout {
        size,
        align,
        repr: Repr::Memory(tail),
        fields,
        variants: variants(),
        pointee: None,
    }
}

fn wide_layout(pointee: LayoutId) -> Layout {
    Layout {
        size: 16,
        align: 8,
        repr: Repr::ScalarPair(
            Scalar::Pointer,
            Scalar::Int {
                bits: 64,
                signed: false,
            },
        ),
        fields: Fields::Primitive,
        variants: variants(),
        pointee: Some(pointee),
    }
}

fn slice_layout() -> Layout {
    memory_layout(
        0,
        2,
        Tail::Slice,
        Fields::Array {
            element: U16,
            stride: 2,
            count: 0,
        },
    )
}

fn dst_layout(align: u64, tail_offset: u64) -> Layout {
    memory_layout(
        0,
        align,
        Tail::Slice,
        Fields::Offsets(vec![
            Field {
                offset: 0,
                layout: U8,
            },
            Field {
                offset: tail_offset,
                layout: SLICE_U16,
            },
        ]),
    )
}

fn layouts() -> LayoutTable {
    LayoutTable(vec![
        scalar_layout(8, 1, 1),
        scalar_layout(16, 2, 2),
        scalar_layout(64, 8, 8),
        slice_layout(),
        dst_layout(1, 1),
        dst_layout(2, 2),
        wide_layout(PACKED_DST),
        wide_layout(UNPACKED_DST),
        memory_layout(
            6,
            2,
            Tail::Sized,
            Fields::Array {
                element: U16,
                stride: 2,
                count: 3,
            },
        ),
        memory_layout(
            7,
            1,
            Tail::Sized,
            Fields::Offsets(vec![
                Field {
                    offset: 0,
                    layout: U8,
                },
                Field {
                    offset: 1,
                    layout: ARRAY_U16,
                },
            ]),
        ),
        dst_layout(2, 1),
        dst_layout(1, 2),
        wide_layout(PACKED_OFFSET_ONLY),
        wide_layout(PACKED_ALIGN_ONLY),
    ])
}

fn extent_raw(name: &str, type_arg: LayoutId, wide: Option<LayoutId>) -> RawInstance {
    let mut locals = vec![U64];
    let mut args = Vec::new();
    let mut call_args = Vec::new();
    if let Some(wide) = wide {
        locals.push(wide);
        args.push(ArgAbi {
            layout: wide,
            mode: PassMode::Pair(Extension::None, Extension::None),
        });
        call_args.push(Operand::Copy(place(1)));
    }
    let arg_count = u32::try_from(args.len()).expect("the extent fixture argument count fits");
    let abi = AbiRecord {
        convention: Convention::Rust,
        args,
        ret: ArgAbi {
            layout: U64,
            mode: PassMode::Direct(Extension::None),
        },
        variadic: false,
        fixed_count: arg_count,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let blocks = vec![
        Block {
            statements: Vec::new(),
            terminator: Terminator {
                loc: LOC,
                kind: TerminatorKind::Call {
                    callee: Callee::Intrinsic {
                        name: name.to_owned(),
                        type_args: vec![type_arg],
                        const_args: Vec::new(),
                    },
                    args: call_args,
                    destination: place(0),
                    target: Some(instance::mir::BlockId(1)),
                    unwind: UnwindAction::Unreachable,
                },
            },
            cleanup: false,
        },
        Block {
            statements: Vec::new(),
            terminator: Terminator {
                loc: LOC,
                kind: TerminatorKind::Return,
            },
            cleanup: false,
        },
    ];
    let body = Body {
        kind: BodyKind::Function(Code {
            abi: AbiId(0),
            locals,
            arg_count,
            blocks,
        }),
        symbol: "extent_case".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: layouts(),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: ".".to_owned(),
        files: vec!["src/main.rs".to_owned()],
        target: TargetDescriptor {
            triple: X86_64_LINUX.to_owned(),
            cpu: "x86-64".to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate dynamic extent test")),
        body,
        abis: AbiRecords(vec![abi]),
    }
}

fn extent_record(
    name: &str,
    type_arg: LayoutId,
    wide: Option<LayoutId>,
) -> Result<crate::CodeRecord, Capability> {
    let raw = extent_raw(name, type_arg, wide);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the dynamic extent instance verifies");
    generate(body, abis, options())
}

fn check_dynamic_extent() {
    let unknown = capability_for_generate_construct("unknown");
    for name in ["size_of_val", "align_of_val"] {
        for (packed, wide_packed) in [
            (PACKED_DST, WIDE_PACKED),
            (PACKED_OFFSET_ONLY, WIDE_PACKED_OFFSET),
            (PACKED_ALIGN_ONLY, WIDE_PACKED_ALIGN),
        ] {
            assert_eq!(
                extent_record(name, packed, Some(wide_packed))
                    .err()
                    .as_ref(),
                Some(&unknown),
                "packed synthetic DST extent for {name} is a typed refusal"
            );
        }
        let unpacked = extent_record(name, UNPACKED_DST, Some(WIDE_UNPACKED))
            .expect("unpacked synthetic DST extent generates");
        assert!(
            !unpacked
                .emit()
                .expect("unpacked extent emits an object")
                .is_empty(),
            "unpacked extent object for {name} is non-empty"
        );
    }
    let sized =
        extent_record("size_of", SIZED_PACKED, None).expect("sized packed extent generates");
    assert!(
        !sized
            .emit()
            .expect("sized packed extent emits an object")
            .is_empty(),
        "sized packed extent object is non-empty"
    );
}

#[test]
fn dynamic_extent_rejects_packed_synthetic_dst() {
    check_dynamic_extent();
}
