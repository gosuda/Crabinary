use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, Symbol, TargetDescriptor, Visibility};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants};
use instance::mir::{BlockId, Operand};
use instance::record::RawInstance;
use instance::terminator::{ATOMIC_ORDERING_SEQ_CST, Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::Object;
use object::read::ObjectSection;
use receipt::digest::Digest;
use receipt::keys::Pin;

mod address;
mod bitand;
mod cas;
mod fence;
mod integer;
mod minmax;
mod nand;
mod or;
mod smax;
mod smin;
mod umax;
mod umin;
mod widths;
mod x86;
mod xadd;
mod xchg;
mod xor;
mod xsub;

use super::cast_abi::single;
use super::{AARCH64_LINUX, X86_64_LINUX, block, cpu_for_triple, object_bytes, options, place};
use crate::generate;

const U64: LayoutId = LayoutId(0);
const PTR: LayoutId = LayoutId(1);
const UNIT: LayoutId = LayoutId(2);
const U128: LayoutId = LayoutId(3);
const U8: LayoutId = LayoutId(4);
const U16: LayoutId = LayoutId(5);
const U32: LayoutId = LayoutId(6);
const I64: LayoutId = LayoutId(7);
const I8: LayoutId = LayoutId(8);
const I16: LayoutId = LayoutId(9);
const I32: LayoutId = LayoutId(10);
const PTR_PTR: LayoutId = LayoutId(11);

fn direct(layout: LayoutId) -> ArgAbi {
    ArgAbi {
        layout,
        mode: PassMode::Direct(Extension::None),
    }
}

fn layouts() -> LayoutTable {
    let int = |bits, signed| {
        single(
            u64::from(bits / 8),
            u64::from(bits / 8),
            Repr::Scalar(Scalar::Int { bits, signed }),
            Fields::Primitive,
        )
    };
    let pointer = Layout {
        size: 8,
        align: 8,
        repr: Repr::Scalar(Scalar::Pointer),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: Some(U64),
    };
    let mut pointer_pointer = pointer.clone();
    pointer_pointer.pointee = Some(PTR);
    let unit = Layout {
        size: 0,
        align: 1,
        repr: Repr::Memory(Tail::Sized),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    };
    LayoutTable(vec![
        int(64, false),
        pointer,
        unit,
        int(128, false),
        int(8, false),
        int(16, false),
        int(32, false),
        int(64, true),
        int(8, true),
        int(16, true),
        int(32, true),
        pointer_pointer,
    ])
}

fn atomic_address_layout(value_layout: LayoutId) -> LayoutId {
    if value_layout == PTR { PTR_PTR } else { PTR }
}

fn pointee_corrected_layouts(value_layout: LayoutId) -> LayoutTable {
    let mut table = layouts();
    table.0[PTR.0 as usize].pointee = Some(value_layout);
    if value_layout == PTR {
        table.0[PTR.0 as usize].pointee = Some(U64);
    }
    table
}

fn abi(args: Vec<ArgAbi>, ret: ArgAbi) -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        fixed_count: u32::try_from(args.len()).expect("the argument count fits u32"),
        args,
        ret,
        variadic: false,
        can_unwind: false,
    }
}

fn atomic_call(store: bool, result_layout: LayoutId, const_args: Vec<u128>) -> Code {
    let (args, locals, arg_count) = if store {
        (
            vec![Operand::Copy(place(1)), Operand::Copy(place(2))],
            vec![UNIT, atomic_address_layout(result_layout), result_layout],
            2,
        )
    } else {
        (
            vec![Operand::Copy(place(1))],
            vec![result_layout, atomic_address_layout(result_layout)],
            1,
        )
    };
    let name = if store { "atomic_store" } else { "atomic_load" };
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: name.to_owned(),
            type_args: vec![result_layout],
            const_args,
        },
        args,
        destination: place(0),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    Code {
        abi: AbiId(0),
        locals,
        arg_count,
        blocks: vec![call, block(TerminatorKind::Return)],
    }
}

fn raw(store: bool, triple: &str, result_layout: LayoutId, const_args: Vec<u128>) -> RawInstance {
    let (args, ret) = if store {
        (
            vec![
                direct(atomic_address_layout(result_layout)),
                direct(result_layout),
            ],
            ArgAbi {
                layout: UNIT,
                mode: PassMode::Ignore,
            },
        )
    } else {
        (
            vec![direct(atomic_address_layout(result_layout))],
            direct(result_layout),
        )
    };
    let body = Body {
        kind: BodyKind::Function(atomic_call(store, result_layout, const_args)),
        symbol: if store { "atomicstore" } else { "atomicload" }.to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: pointee_corrected_layouts(result_layout),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::<Symbol>::new(),
        comp_dir: String::new(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate seqcst atomic test")),
        body,
        abis: AbiRecords(vec![abi(args, ret)]),
    }
}

fn record(
    store: bool,
    triple: &str,
    result_layout: LayoutId,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    record_with_consts(
        store,
        triple,
        result_layout,
        vec![ATOMIC_ORDERING_SEQ_CST, 0],
    )
}

fn record_with_consts(
    store: bool,
    triple: &str,
    result_layout: LayoutId,
    const_args: Vec<u128>,
) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    generate_raw(raw(store, triple, result_layout, const_args))
}

fn generate_raw(raw: RawInstance) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the seqcst atomic instance verifies");
    generate(body, abis, options())
}

fn mismatched_type_arg(store: bool, type_layout: LayoutId) -> RawInstance {
    let mut raw = raw(store, X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST, 0]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the atomic test body is a function")
    };
    let TerminatorKind::Call { callee, .. } = &mut code.blocks[0].terminator.kind else {
        panic!("the atomic test entry is a call")
    };
    let Callee::Intrinsic { type_args, .. } = callee else {
        panic!("the atomic test callee is an intrinsic")
    };
    type_args[0] = type_layout;
    raw
}

fn integer_address() -> RawInstance {
    let mut raw = raw(false, X86_64_LINUX, U64, vec![ATOMIC_ORDERING_SEQ_CST, 0]);
    let instance::body::BodyKind::Function(code) = &mut raw.body.kind else {
        panic!("the atomic test body is a function")
    };
    code.locals[1] = U64;
    raw.abis.0[0].args[0].layout = U64;
    raw
}

fn text(record: &crate::CodeRecord) -> Vec<u8> {
    let bytes = object_bytes(record);
    let object = object::File::parse(bytes.as_slice()).expect("the atomic object parses");
    let section = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Text)
        .expect("the atomic object has a text section");
    section.data().expect("the text section has bytes").to_vec()
}

fn contains(bytes: &[u8], sequence: &[u8]) -> bool {
    bytes
        .windows(sequence.len())
        .any(|window| window == sequence)
}

fn check_x86_seqcst_load_matches_pinned_oracle() {
    let record = record(false, X86_64_LINUX, U64).expect("SeqCst atomic load generation succeeds");
    let text = text(&record);
    assert!(
        contains(&text, &[0x48, 0x8b, 0x07]),
        "x86 SeqCst atomic load is not the pinned plain mov oracle: {text:02x?}"
    );
}

fn check_x86_seqcst_store_matches_pinned_oracle() {
    let record = record(true, X86_64_LINUX, U64).expect("SeqCst atomic store generation succeeds");
    let text = text(&record);
    let fence = text
        .windows(3)
        .position(|window| window == [0x0f, 0xae, 0xf0])
        .unwrap_or_else(|| panic!("x86 SeqCst atomic store has no mfence: {text:02x?}"));
    assert!(
        text[..fence]
            .windows(3)
            .any(|window| { window[0] == 0x48 && window[1] == 0x89 && window[2] & 0xc7 == 0x07 }),
        "x86 SeqCst atomic store has no memory store before its mfence: {text:02x?}"
    );
}

fn check_aarch64_seqcst_load_store_match_pinned_oracle() {
    let load = record(false, AARCH64_LINUX, U64).expect("AArch64 atomic load generation succeeds");
    let store = record(true, AARCH64_LINUX, U64).expect("AArch64 atomic store generation succeeds");
    let load_text = text(&load);
    let store_text = text(&store);
    assert!(
        load_text
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .any(|word| { word & 0xffff_fc00 == 0xc8df_fc00 }),
        "AArch64 SeqCst atomic load is not the pinned ldar oracle: {load_text:02x?}"
    );
    assert!(
        store_text
            .as_chunks::<4>()
            .0
            .iter()
            .copied()
            .map(u32::from_le_bytes)
            .any(|word| { word & 0xffff_fc00 == 0xc89f_fc00 }),
        "AArch64 SeqCst atomic store is not the pinned stlr oracle: {store_text:02x?}"
    );
}

fn check_non_seqcst_and_i128_are_typed_refusals() {
    for const_args in [
        vec![0, 0],
        vec![1, 0],
        vec![2, 0],
        vec![3, 0],
        vec![4, 0],
        vec![5, 0],
        vec![6, 0],
        vec![ATOMIC_ORDERING_SEQ_CST, 1],
        vec![ATOMIC_ORDERING_SEQ_CST],
        vec![ATOMIC_ORDERING_SEQ_CST, 0, 0],
    ] {
        assert_eq!(
            record_with_consts(false, X86_64_LINUX, U64, const_args)
                .expect_err("a non-exact atomic load ordering or volatility is refused")
                .name(),
            "atomics"
        );
    }
    assert_eq!(
        record(false, X86_64_LINUX, U128)
            .expect_err("an i128 SeqCst atomic load is refused")
            .name(),
        "atomics"
    );
}

fn check_mismatched_atomic_shapes_are_typed_refusals() {
    for raw in [
        mismatched_type_arg(false, U32),
        mismatched_type_arg(true, U32),
        integer_address(),
    ]
    .into_iter()
    .enumerate()
    {
        let (index, raw) = raw;
        let pin = raw.pin;
        let (body, abis) = verify(raw, &pin)
            .unwrap_or_else(|error| panic!("mismatched atomic case {index} verifies: {error:?}"));
        assert_eq!(
            generate(body, abis, options())
                .expect_err("a mismatched atomic intrinsic shape is refused")
                .name(),
            "atomics"
        );
    }
}

#[test]
fn x86_seqcst_load_matches_pinned_oracle() {
    check_x86_seqcst_load_matches_pinned_oracle();
}

#[test]
fn x86_seqcst_store_matches_pinned_oracle() {
    check_x86_seqcst_store_matches_pinned_oracle();
}

#[test]
fn aarch64_seqcst_load_store_match_pinned_oracle() {
    check_aarch64_seqcst_load_store_match_pinned_oracle();
}

#[test]
fn non_seqcst_and_i128_are_typed_refusals() {
    check_non_seqcst_and_i128_are_typed_refusals();
}

#[test]
fn mismatched_atomic_shapes_are_typed_refusals() {
    check_mismatched_atomic_shapes_are_typed_refusals();
}
