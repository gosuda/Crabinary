use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, Symbol, TargetDescriptor, Visibility};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Tail, Variants};
use instance::mir::{BlockId, Operand};
use instance::record::RawInstance;
use instance::terminator::{
    ATOMIC_ORDERING_ACQ_REL, ATOMIC_ORDERING_ACQUIRE, ATOMIC_ORDERING_RELAXED,
    ATOMIC_ORDERING_RELEASE, ATOMIC_ORDERING_SEQ_CST, Callee, TerminatorKind, UnwindAction,
};
use instance::verify::verify;
use object::Object;
use object::read::ObjectSection;
use receipt::digest::Digest;
use receipt::keys::Pin;

mod address;
mod bitand;
mod cas;
mod cross_target;
mod fence;
mod integer;
mod memory;
mod minmax;
mod nand;
mod or;
mod ptrarith;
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
        promoted: Vec::new(),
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
