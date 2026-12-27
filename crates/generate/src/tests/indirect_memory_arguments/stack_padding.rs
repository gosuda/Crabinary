//! Rounded fixed-stack argument padding tests.

use cranelift_codegen::ir::ArgumentPurpose;
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, AbiRecords};
use instance::body::{Body, BodyKind, Code, Linkage, Symbol, TargetDescriptor, Visibility};
use instance::constant::{Allocation, Constant};
use instance::key::{OptLevel, Options};
use instance::layout::{Layout, LayoutTable, Repr, Tail, Variants};
use instance::record::RawInstance;
use instance::verify::verify;
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::super::cpu_for_triple;
use super::{BIG, X86_64_LINUX, forward_indirect_memory_call_instance_for, layouts, text_section};
use crate::{CodeRecord, RelocKind, SymbolLinkage, generate};

fn padded_layouts() -> LayoutTable {
    let mut table = layouts();
    table.0[usize::try_from(BIG.0).expect("the layout index fits")] = Layout {
        size: 20,
        align: 4,
        repr: Repr::Memory(Tail::Sized),
        fields: instance::layout::Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    };
    table
}

fn compile_padded(
    triple: &str,
    code: Code,
    constants: Vec<Constant>,
    abis: Vec<AbiRecord>,
    symbols: Vec<Symbol>,
) -> Result<CodeRecord, Capability> {
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: "entry".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: padded_layouts(),
        constants,
        allocations: Vec::<Allocation>::new(),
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
        pin: Pin::new(Digest::of(b"crab generate fixed-stack padding test")),
        body,
        abis: AbiRecords(abis),
    };
    let pin = raw.pin;
    let (verified, abis) = verify(raw, &pin).expect("the fixed-stack padding instance verifies");
    generate(
        verified,
        abis,
        Options {
            debug_lines: false,
            enable_verifier: true,
            opt_level: OptLevel::Speed,
            regalloc_checker: true,
        },
    )
}

fn subsequence_index(text: &[u8], needle: &[u8]) -> Option<usize> {
    text.windows(needle.len())
        .position(|window| window == needle)
}

fn check_memcpy_relocation(record: &CodeRecord, text: &[u8]) {
    let relocation = record
        .relocations()
        .iter()
        .find(|relocation| record.symbols()[relocation.symbol].name == "memcpy")
        .expect("the outgoing fixed-stack copy imports memcpy");
    assert_eq!(relocation.section, 0);
    assert_eq!(relocation.kind, RelocKind::GotPcRel4);
    assert_eq!(relocation.addend, -4);
    assert_eq!(
        record.symbols()[relocation.symbol].linkage,
        SymbolLinkage::Import
    );
    let offset = usize::try_from(relocation.offset).expect("the relocation offset fits");
    assert_eq!(&text[offset - 3..offset], &[0x48, 0x8b, 0x05]);
    assert_eq!(&text[offset + 4..offset + 6], &[0xff, 0xd0]);
}

fn check_rounded_padding_is_zeroed(record: &CodeRecord, text: &[u8]) {
    let mut positions = Vec::new();
    for byte_offset in 0..4u8 {
        let displacement = 0x34 + byte_offset;
        let position = subsequence_index(text, &[0xc6, 0x44, 0x24, displacement, 0])
            .expect("a rounded fixed-stack padding byte is zeroed");
        positions.push(position);
    }
    assert!(positions.windows(2).all(|pair| pair[0] < pair[1]));
    let destination = subsequence_index(text, &[0x48, 0x8d, 0x3c, 0x24])
        .expect("the caller uses the outgoing stack argument area as memcpy destination");
    let size = subsequence_index(text, &[0xba, 0x18, 0, 0, 0])
        .expect("the caller copies the rounded 24-byte stack argument");
    assert!(positions[3] < destination);
    assert!(destination < size);
    check_memcpy_relocation(record, text);
}

fn check_rounded_fixed_stack_padding_is_zeroed() {
    let (code, constants, mut abis, symbols) = forward_indirect_memory_call_instance_for(BIG);
    for abi in &mut abis {
        abi.args[0].mode = instance::abi::PassMode::Indirect {
            stack_align: Some(4),
            unsized_meta: false,
        };
    }
    let lowered = crate::abi::lower(
        &abis[0],
        &padded_layouts(),
        CallConv::SystemV,
        &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
    )
    .expect("the rounded fixed-stack argument has an ABI lowering");
    assert_eq!(
        lowered.signature.params[0].purpose,
        ArgumentPurpose::StructArgument(24)
    );
    let record = compile_padded(X86_64_LINUX, code, constants, abis, symbols)
        .expect("a rounded fixed-stack indirect forwarding call lowers");
    let text = text_section(&record);
    check_rounded_padding_is_zeroed(&record, &text);
}

#[test]
fn rounded_fixed_stack_padding_is_zeroed() {
    check_rounded_fixed_stack_padding_is_zeroed();
}
