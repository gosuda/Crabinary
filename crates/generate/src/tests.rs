use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, StaticData, Symbol, SymbolId, SymbolKind, TargetDescriptor,
    Visibility,
};
use instance::constant::{AllocId, Allocation};
use instance::key::{OptLevel, Options};
use instance::layout::{Fields, Layout, LayoutId, LayoutTable, Repr, Scalar, Variants};
use instance::mir::{Block, BlockId, LocalId, Place, SourceLoc};
use instance::record::RawInstance;
use instance::terminator::{Callee, Terminator, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::read::{ObjectSection, RelocationFlags};
use object::{Object, elf};
use receipt::digest::Digest;
use receipt::keys::Pin;

mod abort_terminators;
mod aggregates_and_enums;
mod apple_deployment;
mod atomic_seqcst;
mod calling_conventions;
mod cast_abi;
mod cast_abi_aarch64;
mod cast_abi_hfa;
mod cast_abi_hfa_object;
mod cast_abi_i128;
mod cast_abi_nonpower;
mod cast_abi_padded;
mod cast_abi_partial;
mod cast_abi_pressure;
mod cast_abi_vector;
mod cast_abi_wide;
mod cast_abi_x86;
mod cmp_ordering;
mod compile_fail;
mod copy_nonoverlapping;
mod debug_lines;
mod debug_sections;
mod dynamic_extent;
pub(crate) mod exec;
pub(crate) mod fixture;
mod float_narrow;
mod float_remainder;
mod frame_pointers;
mod i128_abi;
mod i128_cast;
mod i128_div;
mod i128_mul_overflow;
mod i128_switch;
mod indirect_and_memory;
mod indirect_memory_arguments;
mod indirect_memory_returns;
mod line_sections;
mod macho_sections;
mod macho_typed_sections;
mod object_formats;
mod overaligned_temporaries;
mod pair_abi;
mod pointer_constants;
mod pointer_offsets;
mod probestack;
mod programs;
mod scratch;
mod srem_overflow;
mod static_relocations;
mod target_cpu;
mod tls;
mod type_validity;
mod unwind;
mod unwind_aarch64;
mod variadic;
mod visibility;
mod zero_data;
use crate::{CodeRecord, generate};
const U32: LayoutId = LayoutId(0);
const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const I686_LINUX: &str = "i686-unknown-linux-gnu";
const X86_64_X32_LINUX: &str = "x86_64-unknown-linux-gnux32";
const AARCH64_ILP32_LINUX: &str = "aarch64-unknown-linux-gnu_ilp32";
const X86_64_ANDROID: &str = "x86_64-linux-android";
const AARCH64_ANDROID: &str = "aarch64-linux-android";
const LOC: SourceLoc = SourceLoc {
    file: 0,
    line: 1,
    column: 1,
};

fn options() -> Options {
    Options {
        debug_lines: false,
        enable_verifier: true,
        opt_level: OptLevel::None,
        regalloc_checker: false,
    }
}

fn checked_options() -> Options {
    Options {
        opt_level: OptLevel::Speed,
        regalloc_checker: true,
        ..options()
    }
}

fn cpu_for_triple(triple: &str) -> &'static str {
    if triple.starts_with("x86_64-apple") {
        "penryn"
    } else if triple.starts_with("x86_64") {
        "x86-64"
    } else {
        "generic"
    }
}

fn layout() -> Layout {
    Layout {
        size: 4,
        align: 4,
        repr: Repr::Scalar(Scalar::Int {
            bits: 32,
            signed: false,
        }),
        fields: Fields::Primitive,
        variants: Variants::Single {
            index: 0,
            discriminant: 0,
        },
        pointee: None,
    }
}

fn place(local: u32) -> Place {
    Place {
        local: LocalId(local),
        projection: Vec::new(),
    }
}

fn block(kind: TerminatorKind) -> Block {
    Block {
        statements: Vec::new(),
        terminator: Terminator { loc: LOC, kind },
        cleanup: false,
    }
}

fn code() -> Code {
    Code {
        abi: AbiId(0),
        locals: vec![U32],
        arg_count: 0,
        blocks: vec![
            block(TerminatorKind::Call {
                callee: Callee::Direct {
                    symbol: SymbolId(0),
                    abi: AbiId(0),
                },
                args: Vec::new(),
                destination: place(0),
                target: Some(BlockId(1)),
                unwind: UnwindAction::Unreachable,
            }),
            block(TerminatorKind::Return),
        ],
    }
}

fn abi() -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        args: Vec::new(),
        ret: ArgAbi {
            layout: U32,
            mode: PassMode::Direct(Extension::None),
        },
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn raw(triple: &str, pic: bool) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(code()),
        symbol: "caller".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: LayoutTable(vec![layout()]),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec![Symbol {
            name: "callee".to_owned(),
            kind: SymbolKind::Function,
            weak: false,
        }],
        comp_dir: ".".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate target test")),
        body,
        abis: AbiRecords(vec![abi()]),
    }
}

fn static_raw(triple: &str) -> RawInstance {
    let body = Body {
        kind: BodyKind::Static(StaticData {
            alloc: AllocId(0),
            thread_local: false,
        }),
        symbol: "static".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: LayoutTable::default(),
        constants: Vec::new(),
        allocations: vec![Allocation {
            bytes: vec![1, 2, 3, 4],
            align: 4,
            mutable: false,
            relocations: Vec::new(),
        }],
        symbols: Vec::new(),
        comp_dir: ".".to_owned(),
        files: Vec::new(),
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate static target test")),
        body,
        abis: AbiRecords::default(),
    }
}

fn static_record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = static_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the static instance verifies");
    generate(body, abis, options())
}

fn record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    record_with_pic(triple, true)
}

fn record_with_pic(triple: &str, pic: bool) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = raw(triple, pic);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the direct-call instance verifies");
    generate(body, abis, options())
}

fn object_bytes(record: &CodeRecord) -> Vec<u8> {
    record.emit().expect("the code record emits an object")
}

fn relocation_types(bytes: &[u8]) -> Vec<u32> {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    object
        .sections()
        .flat_map(|section| section.relocations())
        .map(|(_, relocation)| match relocation.flags() {
            RelocationFlags::Elf { r_type } => r_type.0,
            _ => 0,
        })
        .collect()
}

fn machine(bytes: &[u8]) -> u16 {
    assert!(bytes.len() >= 20);
    assert_eq!(&bytes[..4], b"\x7fELF");
    u16::from_le_bytes([bytes[18], bytes[19]])
}

fn check_x86_64_linux_generation_keeps_x86_object_evidence() {
    let record = record(X86_64_LINUX).expect("x86-64 Linux generation succeeds");
    let bytes = object_bytes(&record);
    assert_eq!(machine(&bytes), elf::EM_X86_64.0);
    let types = relocation_types(&bytes);
    assert!(types.contains(&elf::R_X86_64_GOTPCREL.0) || types.contains(&elf::R_X86_64_PLT32.0));
}

fn check_aarch64_linux_generation_emits_aarch64_object_evidence() {
    let record = record(AARCH64_LINUX).expect("AArch64 Linux generation succeeds");
    let bytes = object_bytes(&record);
    assert_eq!(machine(&bytes), elf::EM_AARCH64.0);
    let types = relocation_types(&bytes);
    let got = types.contains(&elf::R_AARCH64_ADR_GOT_PAGE.0)
        && types.contains(&elf::R_AARCH64_LD64_GOT_LO12_NC.0);
    assert!(got || types.contains(&elf::R_AARCH64_CALL26.0));
}

fn check_aarch64_linux_non_pic_generation_emits_an_absolute_relocation() {
    let record =
        record_with_pic(AARCH64_LINUX, false).expect("non-PIC AArch64 Linux generation succeeds");
    let bytes = object_bytes(&record);
    assert_eq!(machine(&bytes), elf::EM_AARCH64.0);
    let types = relocation_types(&bytes);
    assert!(types.contains(&elf::R_AARCH64_ABS64.0) || types.contains(&elf::R_AARCH64_CALL26.0));
}

fn check_aarch64_linux_static_emits_an_aarch64_object() {
    let record = static_record(AARCH64_LINUX).expect("AArch64 Linux static generation succeeds");
    assert_eq!(machine(&object_bytes(&record)), elf::EM_AARCH64.0);
}

fn check_android_generation_keeps_elf_object_evidence() {
    for (triple, machine_id) in [
        (X86_64_ANDROID, elf::EM_X86_64.0),
        (AARCH64_ANDROID, elf::EM_AARCH64.0),
    ] {
        let record = record(triple).expect("Android generation succeeds");
        assert_eq!(machine(&object_bytes(&record)), machine_id);
    }
}

fn check_i686_linux_generation_has_no_product_backend() {
    assert!(record(I686_LINUX).is_err());
}

fn check_ilp32_linux_generation_has_no_product_backend() {
    assert!(record(X86_64_X32_LINUX).is_err());
    assert!(record(AARCH64_ILP32_LINUX).is_err());
}

fn check_direct_self_references_resolve_to_the_defined_symbol() {
    for triple in [X86_64_LINUX, AARCH64_LINUX] {
        let mut input = raw(triple, true);
        input.body.symbols[0].name = "caller".to_owned();
        let pin = input.pin;
        let (body, abis) = verify(input, &pin).expect("the recursive instance verifies");
        let record = generate(body, abis, options()).expect("a recursive direct call lowers");
        object::File::parse(object_bytes(&record).as_slice()).expect("the recursive object parses");
        assert!(record.relocations().iter().any(|relocation| {
            let symbol = &record.symbols()[relocation.symbol];
            symbol.name == "caller" && symbol.section == Some(0)
        }));
    }
}

#[test]
fn android_generation_keeps_elf_object_evidence() {
    check_android_generation_keeps_elf_object_evidence();
}

#[test]
fn x86_64_linux_generation_keeps_x86_object_evidence() {
    check_x86_64_linux_generation_keeps_x86_object_evidence();
}

#[test]
fn aarch64_linux_generation_emits_aarch64_object_evidence() {
    check_aarch64_linux_generation_emits_aarch64_object_evidence();
}

#[test]
fn aarch64_linux_non_pic_generation_emits_an_absolute_relocation() {
    check_aarch64_linux_non_pic_generation_emits_an_absolute_relocation();
}

#[test]
fn aarch64_linux_static_emits_an_aarch64_object() {
    check_aarch64_linux_static_emits_an_aarch64_object();
}

#[test]
fn ilp32_linux_generation_has_no_product_backend() {
    check_ilp32_linux_generation_has_no_product_backend();
}

#[test]
fn i686_linux_generation_has_no_product_backend() {
    check_i686_linux_generation_has_no_product_backend();
}

#[test]
fn direct_self_references_resolve_to_the_defined_symbol() {
    check_direct_self_references_resolve_to_the_defined_symbol();
}
