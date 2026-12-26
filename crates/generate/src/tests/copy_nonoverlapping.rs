use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::key::{OptLevel, Options};
use instance::layout::{
    Field, Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants,
};
use instance::mir::{Operand, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use instance::verify::verify;
use object::read::ObjectSection;
use object::{Object, SectionKind};
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{AARCH64_LINUX, LOC, U32, X86_64_LINUX, block, cpu_for_triple, object_bytes, place};
use crate::{CodeRecord, generate};

const U8: LayoutId = LayoutId(1);
const U64: LayoutId = LayoutId(2);
const UNIT: LayoutId = LayoutId(3);
const SLICE_ZST: LayoutId = LayoutId(4);
const SLICE_PREFIX: LayoutId = LayoutId(5);
const DYN_ZST: LayoutId = LayoutId(6);
const DYN_PREFIX: LayoutId = LayoutId(7);
const PTR_U32: LayoutId = LayoutId(8);
const PTR_U8: LayoutId = LayoutId(9);
const PTR_UNIT: LayoutId = LayoutId(10);
const PTR_SLICE_ZST: LayoutId = LayoutId(11);
const PTR_SLICE_PREFIX: LayoutId = LayoutId(12);
const PTR_DYN_ZST: LayoutId = LayoutId(13);
const PTR_DYN_PREFIX: LayoutId = LayoutId(14);
const WIDE_PTR_SLICE: LayoutId = LayoutId(15);

fn single(size: u64, align: u64, repr: Repr, fields: Fields, pointee: Option<LayoutId>) -> Layout {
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

fn int_layout(bits: u16) -> Layout {
    let bytes = u64::from(bits / 8);
    let scalar = Scalar::Int {
        bits,
        signed: false,
    };
    single(bytes, bytes, Repr::Scalar(scalar), Fields::Primitive, None)
}

fn thin_ptr(pointee: LayoutId) -> Layout {
    single(
        8,
        8,
        Repr::Scalar(Scalar::Pointer),
        Fields::Primitive,
        Some(pointee),
    )
}

fn layouts() -> LayoutTable {
    let usize_scalar = Scalar::Int {
        bits: 64,
        signed: false,
    };
    let slice_fields = Fields::Array {
        element: U8,
        stride: 1,
        count: 0,
    };
    let slice_prefix_fields = Fields::Offsets(vec![
        Field {
            offset: 0,
            layout: U32,
        },
        Field {
            offset: 4,
            layout: SLICE_ZST,
        },
    ]);
    let dyn_prefix_fields = Fields::Offsets(vec![
        Field {
            offset: 0,
            layout: U64,
        },
        Field {
            offset: 8,
            layout: DYN_ZST,
        },
    ]);
    let unit = single(
        0,
        1,
        Repr::Memory(Tail::Sized),
        Fields::Offsets(Vec::new()),
        None,
    );
    LayoutTable(vec![
        int_layout(32),
        int_layout(8),
        int_layout(64),
        unit,
        single(0, 1, Repr::Memory(Tail::Slice), slice_fields, None),
        single(4, 4, Repr::Memory(Tail::Slice), slice_prefix_fields, None),
        single(
            0,
            1,
            Repr::Memory(Tail::TraitObject),
            Fields::Primitive,
            None,
        ),
        single(
            8,
            8,
            Repr::Memory(Tail::TraitObject),
            dyn_prefix_fields,
            None,
        ),
        thin_ptr(U32),
        thin_ptr(U8),
        thin_ptr(UNIT),
        thin_ptr(SLICE_ZST),
        thin_ptr(SLICE_PREFIX),
        thin_ptr(DYN_ZST),
        thin_ptr(DYN_PREFIX),
        single(
            16,
            8,
            Repr::ScalarPair(Scalar::Pointer, usize_scalar),
            Fields::Primitive,
            Some(SLICE_ZST),
        ),
    ])
}

fn direct(layout: LayoutId) -> ArgAbi {
    ArgAbi {
        layout,
        mode: PassMode::Direct(Extension::None),
    }
}

fn compile_copy(triple: &str, source: LayoutId, dest: LayoutId) -> Result<CodeRecord, Capability> {
    let mut entry = block(TerminatorKind::Return);
    entry.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::CopyNonOverlapping {
            source: Operand::Copy(place(1)),
            destination: Operand::Copy(place(2)),
            count: Operand::Copy(place(3)),
        },
    });
    let code = Code {
        abi: AbiId(0),
        locals: vec![UNIT, source, dest, U64],
        arg_count: 3,
        blocks: vec![entry],
    };
    let abi = AbiRecord {
        convention: Convention::C,
        args: vec![direct(source), direct(dest), direct(U64)],
        ret: ArgAbi {
            layout: UNIT,
            mode: PassMode::Ignore,
        },
        variadic: false,
        fixed_count: 3,
        can_unwind: false,
    };
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: "copy_test".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: layouts(),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: "/workspace".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate copy_nonoverlapping test")),
        body,
        abis: AbiRecords(vec![abi]),
    };
    let pin = raw.pin;
    let Ok((verified, abis)) = verify(raw, &pin) else {
        return Err(crate::lower::unsupported());
    };
    let options = Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: true,
    };
    generate(verified, abis, options)
}

fn text_len(record: &CodeRecord) -> usize {
    let bytes = object_bytes(record);
    let parsed = object::File::parse(bytes.as_slice()).expect("the generated object parses");
    let section = parsed
        .sections()
        .find(|sec| sec.kind() == SectionKind::Text)
        .expect("the object contains a text section");
    section.data().expect("the text section has data").len()
}

fn check_unsized_and_mismatched_pointees_are_refused() {
    let cases = [
        ("slice_zst", PTR_SLICE_ZST, PTR_SLICE_ZST),
        ("slice_prefix", PTR_SLICE_PREFIX, PTR_SLICE_PREFIX),
        ("dyn_zst", PTR_DYN_ZST, PTR_DYN_ZST),
        ("dyn_prefix", PTR_DYN_PREFIX, PTR_DYN_PREFIX),
        ("dest_slice_zst", PTR_U32, PTR_SLICE_ZST),
        ("dest_slice_prefix", PTR_U32, PTR_SLICE_PREFIX),
        ("dest_dyn_zst", PTR_U32, PTR_DYN_ZST),
        ("dest_dyn_prefix", PTR_U32, PTR_DYN_PREFIX),
        ("source_slice_prefix", PTR_SLICE_PREFIX, PTR_U32),
        ("source_dyn_prefix", PTR_DYN_PREFIX, PTR_U32),
        ("wide_slice", WIDE_PTR_SLICE, WIDE_PTR_SLICE),
        ("size_mismatch", PTR_U8, PTR_U32),
        ("zst_mismatch", PTR_UNIT, PTR_U32),
    ];
    let mut accepted = Vec::new();
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        for (name, source, dest) in cases {
            match compile_copy(triple, source, dest) {
                Ok(_) => accepted.push(format!("{triple} {name}")),
                Err(cap) => assert_eq!(cap.name(), "unknown", "{triple} {name}"),
            }
        }
    }
    assert!(
        accepted.is_empty(),
        "unsized or mismatched copy_nonoverlapping unexpectedly lowered: {accepted:?}"
    );
}

fn check_sized_pointees_lower_copy_nonoverlapping() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let zst =
            compile_copy(triple, PTR_UNIT, PTR_UNIT).expect("sized ZST copy_nonoverlapping lowers");
        let word =
            compile_copy(triple, PTR_U32, PTR_U32).expect("sized u32 copy_nonoverlapping lowers");
        assert_eq!(zst.relocations(), []);
        assert_eq!(word.relocations(), []);
        assert!(text_len(&zst) < text_len(&word));
    }
}

#[test]
fn unsized_and_mismatched_pointees_are_refused() {
    check_unsized_and_mismatched_pointees_are_refused();
}

#[test]
fn sized_pointees_lower_copy_nonoverlapping() {
    check_sized_pointees_lower_copy_nonoverlapping();
}
