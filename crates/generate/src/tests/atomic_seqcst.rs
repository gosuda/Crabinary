use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, TargetDescriptor, Visibility,
};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants};
use instance::mir::{BlockId, Operand};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::Object;
use object::read::ObjectSection;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::cast_abi::single;
use super::{AARCH64_LINUX, X86_64_LINUX, block, cpu_for_triple, object_bytes, options, place};
use crate::generate;

const U64: LayoutId = LayoutId(0);
const PTR: LayoutId = LayoutId(1);
const UNIT: LayoutId = LayoutId(2);
const U128: LayoutId = LayoutId(3);

fn direct(layout: LayoutId) -> ArgAbi {
    ArgAbi {
        layout,
        mode: PassMode::Direct(Extension::None),
    }
}

fn layouts() -> LayoutTable {
    let int = |bits| {
        single(
            u64::from(bits / 8),
            u64::from(bits / 8),
            Repr::Scalar(Scalar::Int {
                bits,
                signed: false,
            }),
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
    LayoutTable(vec![int(64), pointer, unit, int(128)])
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

fn atomic_call(store: bool, result_layout: LayoutId) -> Code {
    let (args, locals, arg_count) = if store {
        (
            vec![Operand::Copy(place(1)), Operand::Copy(place(2))],
            vec![UNIT, PTR, U64],
            2,
        )
    } else {
        (vec![Operand::Copy(place(1))], vec![U64, PTR], 1)
    };
    let name = if store { "atomic_store" } else { "atomic_load" };
    let call = block(TerminatorKind::Call {
        callee: Callee::Intrinsic {
            name: name.to_owned(),
            type_args: vec![result_layout],
            const_args: vec![4, 0],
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

fn raw(store: bool, triple: &str, result_layout: LayoutId) -> RawInstance {
    let (args, ret) = if store {
        (
            vec![direct(PTR), direct(U64)],
            ArgAbi {
                layout: UNIT,
                mode: PassMode::Ignore,
            },
        )
    } else {
        (vec![direct(PTR)], direct(U64))
    };
    let body = Body {
        kind: BodyKind::Function(atomic_call(store, result_layout)),
        symbol: if store { "atomicstore" } else { "atomicload" }.to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: layouts(),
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

fn record(store: bool, triple: &str, result_layout: LayoutId) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    let raw = raw(store, triple, result_layout);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the seqcst atomic instance verifies");
    generate(body, abis, options())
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
    assert!(
        text.windows(3).any(|window| {
            window[0] == 0x48 && window[1] == 0x87 && matches!(window[2], 0x01 | 0x08 | 0x09 | 0x11 | 0x19)
        }),
        "x86 SeqCst atomic store is not the pinned xchg oracle: {text:02x?}"
    );
}

fn check_aarch64_seqcst_load_store_match_pinned_oracle() {
    let load = record(false, AARCH64_LINUX, U64).expect("AArch64 atomic load generation succeeds");
    let store = record(true, AARCH64_LINUX, U64).expect("AArch64 atomic store generation succeeds");
    let load_text = text(&load);
    let store_text = text(&store);
    assert!(
        contains(&load_text, &[0x08, 0xfd, 0xdf, 0xc8])
            || contains(&load_text, &[0x00, 0xfd, 0xdf, 0xc8]),
        "AArch64 SeqCst atomic load is not the pinned ldar oracle: {load_text:02x?}"
    );
    assert!(
        store_text.as_chunks::<4>().0.iter().copied().map(u32::from_le_bytes).any(|word| {
            word & 0xffff_fc00 == 0xc89f_fc00
        }),
        "AArch64 SeqCst atomic store is not the pinned stlr oracle: {store_text:02x?}"
    );
}

fn check_non_seqcst_and_i128_are_typed_refusals() {
    for result_layout in [U128] {
        assert_eq!(
            record(false, X86_64_LINUX, result_layout)
                .expect_err("an i128 SeqCst atomic load is refused")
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
