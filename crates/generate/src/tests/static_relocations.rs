use instance::body::{Symbol, SymbolId, SymbolKind};
use instance::constant::{AllocId, Allocation, RelocTarget, Relocation};
use instance::record::RawInstance;
use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _, RelocationFlags, RelocationTarget};
use object::{Object, elf, macho, pe};
use receipt::capability::Capability;

use super::{object_bytes, options, static_raw};
use crate::{CodeRecord, generate};

mod nested;

const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn static_relocation_raw(triple: &str) -> RawInstance {
    let mut raw = static_raw(triple);
    raw.body.allocations[0] = Allocation {
        bytes: vec![0; 8],
        align: 8,
        mutable: false,
        relocations: vec![Relocation {
            offset: 0,
            target: RelocTarget::Symbol(SymbolId(0)),
            addend: 3,
        }],
    };
    raw.body.symbols = vec![Symbol {
        name: "callee".to_owned(),
        kind: SymbolKind::Function,
        weak: false,
    }];
    raw
}

fn static_allocation_relocation_raw(triple: &str) -> RawInstance {
    let mut raw = static_raw(triple);
    raw.body.allocations = vec![
        Allocation {
            bytes: vec![0; 8],
            align: 8,
            mutable: false,
            relocations: vec![Relocation {
                offset: 0,
                target: RelocTarget::Alloc(AllocId(1)),
                addend: 3,
            }],
        },
        Allocation {
            bytes: vec![9, 8, 7, 6],
            align: 4,
            mutable: false,
            relocations: Vec::new(),
        },
    ];
    raw
}

fn static_allocation_relocation_record(triple: &str) -> Result<CodeRecord, Capability> {
    let raw = static_allocation_relocation_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the allocation-relocated static verifies");
    generate(body, abis, options())
}

fn static_relocation_record(triple: &str) -> Result<CodeRecord, Capability> {
    let raw = static_relocation_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the relocated static instance verifies");
    generate(body, abis, options())
}

fn static_self_relocation_record(triple: &str) -> Result<CodeRecord, Capability> {
    let mut raw = static_relocation_raw(triple);
    raw.body.symbols[0] = Symbol {
        name: "static".to_owned(),
        kind: SymbolKind::Data,
        weak: false,
    };
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the self-relocated static verifies");
    generate(body, abis, options())
}

fn first_relocation(bytes: &[u8], section_name: &str) -> object::read::Relocation {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(section_name))
        .expect("the static relocation section exists");
    let mut relocations = section.relocations();
    let (offset, relocation) = relocations.next().expect("the static relocation exists");
    assert_eq!(offset, 0);
    assert!(relocations.next().is_none());
    relocation
}

fn section_word(bytes: &[u8], section_name: &str) -> u64 {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(section_name))
        .expect("the static relocation section exists");
    let data = section.data().expect("the static relocation data exists");
    u64::from_le_bytes(
        data[..8]
            .try_into()
            .expect("the static relocation word exists"),
    )
}

fn relocation_symbol_name(bytes: &[u8], relocation: &object::read::Relocation) -> String {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let RelocationTarget::Symbol(index) = relocation.target() else {
        panic!("the static relocation targets a symbol");
    };
    let symbol = object
        .symbol_by_index(index)
        .expect("the relocation target symbol parses");
    assert!(symbol.is_undefined());
    assert!(!symbol.is_weak());
    symbol
        .name()
        .expect("the target symbol has a name")
        .to_owned()
}

fn check_elf(triple: &str, relocation_type: elf::RelocationType) {
    let record = static_relocation_record(triple).expect("ELF static generation succeeds");
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the ELF object parses");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(".data.rel.ro"))
        .expect("the ELF object has a relro data section");
    assert_eq!(
        section.flags(),
        object::SectionFlags::Elf {
            sh_type: elf::SHT_PROGBITS,
            sh_flags: elf::SHF_ALLOC | elf::SHF_WRITE,
        }
    );
    let relocation = first_relocation(&bytes, ".data.rel.ro");
    assert_eq!(
        relocation.flags(),
        RelocationFlags::Elf {
            r_type: relocation_type,
        }
    );
    assert_eq!(relocation.addend(), 3);
    assert_eq!(relocation_symbol_name(&bytes, &relocation), "callee");
}

fn check_macho(triple: &str, relocation_type: macho::RelocationType) {
    let record = static_relocation_record(triple).expect("Mach-O static generation succeeds");
    let bytes = object_bytes(&record);
    let relocation = first_relocation(&bytes, "__const");
    assert_eq!(
        relocation.flags(),
        RelocationFlags::MachO {
            r_type: relocation_type,
            r_pcrel: false,
            r_length: 3,
        }
    );
    assert_eq!(relocation.addend(), 0);
    assert_eq!(section_word(&bytes, "__const"), 3);
    assert_eq!(relocation_symbol_name(&bytes, &relocation), "_callee");
}

fn check_coff(triple: &str, relocation_type: pe::RelocationType) {
    let record = static_relocation_record(triple).expect("COFF static generation succeeds");
    let bytes = object_bytes(&record);
    let relocation = first_relocation(&bytes, ".rdata");
    assert_eq!(
        relocation.flags(),
        RelocationFlags::Coff {
            typ: relocation_type,
        }
    );
    assert_eq!(relocation.addend(), 0);
    assert_eq!(section_word(&bytes, ".rdata"), 3);
    assert_eq!(relocation_symbol_name(&bytes, &relocation), "callee");
}

fn check_static_symbol_relocations_use_target_encodings() {
    check_elf(X86_64_LINUX, elf::R_X86_64_64);
    check_elf(AARCH64_LINUX, elf::R_AARCH64_ABS64);
    check_macho(X86_64_MACOS, macho::X86_64_RELOC_UNSIGNED);
    check_macho(AARCH64_MACOS, macho::ARM64_RELOC_UNSIGNED);
    check_coff(X86_64_WINDOWS, pe::IMAGE_REL_AMD64_ADDR64);
    check_coff(AARCH64_WINDOWS, pe::IMAGE_REL_ARM64_ADDR64);
}

#[test]
fn static_symbol_relocations_use_target_encodings() {
    check_static_symbol_relocations_use_target_encodings();
}

fn section_index(bytes: &[u8], segment: Option<&str>, name: &str) -> object::read::SectionIndex {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    object
        .sections()
        .find(|section| section.name() == Ok(name) && section.segment_name().unwrap() == segment)
        .expect("the requested section exists")
        .index()
}

fn section_bytes(bytes: &[u8], index: object::read::SectionIndex) -> Vec<u8> {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    object
        .section_by_index(index)
        .expect("the section index parses")
        .data()
        .expect("the section has data")
        .to_vec()
}

fn relocation_defined_section(
    bytes: &[u8],
    relocation: &object::read::Relocation,
) -> object::read::SectionIndex {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let RelocationTarget::Symbol(index) = relocation.target() else {
        panic!("the allocation relocation targets a symbol");
    };
    let symbol = object
        .symbol_by_index(index)
        .expect("the relocation target symbol parses");
    assert!(!symbol.is_undefined());
    assert!(symbol.is_local());
    assert_eq!(symbol.kind(), object::SymbolKind::Data);
    symbol
        .section_index()
        .expect("the allocation target symbol is defined")
}

fn check_leaf_allocation_relocations_stay_in_target_sections() {
    let linux = static_allocation_relocation_record(X86_64_LINUX)
        .expect("Linux allocation static generation succeeds");
    let bytes = object_bytes(&linux);
    let relocation = first_relocation(&bytes, ".data.rel.ro");
    let target = section_index(&bytes, None, ".rodata");
    assert_eq!(relocation_defined_section(&bytes, &relocation), target);
    assert_eq!(section_bytes(&bytes, target), [9, 8, 7, 6]);

    let macos = static_allocation_relocation_record(X86_64_MACOS)
        .expect("macOS allocation static generation succeeds");
    let bytes = object_bytes(&macos);
    let relocation = first_relocation(&bytes, "__const");
    let target = section_index(&bytes, Some("__TEXT"), "__const");
    assert_eq!(relocation_defined_section(&bytes, &relocation), target);
    assert_eq!(section_bytes(&bytes, target), [9, 8, 7, 6]);

    let windows = static_allocation_relocation_record(X86_64_WINDOWS)
        .expect("Windows allocation static generation succeeds");
    let bytes = object_bytes(&windows);
    let relocation = first_relocation(&bytes, ".rdata");
    let candidates = object::File::parse(bytes.as_slice())
        .expect("the Windows object parses")
        .sections()
        .filter(|section| section.name() == Ok(".rdata"))
        .map(|section| section.index())
        .collect::<Vec<_>>();
    target_in_candidates(
        &candidates,
        relocation_defined_section(&bytes, &relocation),
        &bytes,
    );
}

fn target_in_candidates(
    candidates: &[object::read::SectionIndex],
    target: object::read::SectionIndex,
    bytes: &[u8],
) {
    assert!(candidates.contains(&target));
    assert_eq!(section_bytes(bytes, target), [9, 8, 7, 6]);
}

#[test]
fn leaf_allocation_relocations_stay_in_target_sections() {
    check_leaf_allocation_relocations_stay_in_target_sections();
}

fn weak_symbol_relocation_record(triple: &str) -> Result<CodeRecord, Capability> {
    let mut raw = static_relocation_raw(triple);
    raw.body.allocations[0].bytes.resize(16, 0);
    raw.body.allocations[0].relocations.push(Relocation {
        offset: 8,
        target: RelocTarget::Symbol(SymbolId(0)),
        addend: 5,
    });
    raw.body.symbols[0].weak = true;
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the weak-relocated static verifies");
    generate(body, abis, options())
}

fn check_relocation_target_weak(bytes: &[u8], section_name: &str) {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(section_name))
        .expect("the weak relocation section exists");
    let relocations = section.relocations().collect::<Vec<_>>();
    let mut offsets = relocations
        .iter()
        .map(|(offset, _)| *offset)
        .collect::<Vec<_>>();
    offsets.sort_unstable();
    assert_eq!(offsets, [0, 8]);
    let targets = relocations
        .iter()
        .map(|(_, relocation)| match relocation.target() {
            RelocationTarget::Symbol(index) => index,
            _ => panic!("the weak relocations target symbols"),
        })
        .collect::<Vec<_>>();
    assert_eq!(targets[0], targets[1]);
    let symbol = object
        .symbol_by_index(targets[0])
        .expect("the weak relocation target symbol parses");
    assert_eq!(symbol.section_index(), None);
    assert!(symbol.is_weak());
}

fn check_coff_weak_external_auxiliary(bytes: &[u8]) {
    let coff: object::read::coff::CoffFile<'_, &[u8], object::pe::ImageFileHeader> =
        object::read::coff::CoffFile::parse(bytes).expect("the COFF object parses");
    let weak = coff
        .symbols()
        .find(|symbol| symbol.name() == Ok("callee"))
        .expect("the weak COFF symbol exists");
    assert!(weak.is_weak());
    let auxiliary = coff
        .coff_symbol_table()
        .aux_weak_external(weak.index())
        .expect("the weak COFF auxiliary record exists");
    let default = coff
        .symbol_by_index(auxiliary.default_symbol())
        .expect("the weak COFF default symbol exists");
    assert!(
        default
            .name()
            .is_ok_and(|name| name.starts_with(".weak.callee."))
    );
    assert!(!default.is_weak());
}

fn check_weak_relocation_targets_stay_weak() {
    for (triple, section) in [
        (X86_64_LINUX, ".data.rel.ro"),
        (AARCH64_LINUX, ".data.rel.ro"),
        (X86_64_MACOS, "__const"),
        (AARCH64_MACOS, "__const"),
        (X86_64_WINDOWS, ".rdata"),
        (AARCH64_WINDOWS, ".rdata"),
    ] {
        let record = weak_symbol_relocation_record(triple).expect("a weak-relocated static lowers");
        let bytes = object_bytes(&record);
        check_relocation_target_weak(&bytes, section);
        if matches!(triple, X86_64_WINDOWS | AARCH64_WINDOWS) {
            check_coff_weak_external_auxiliary(&bytes);
        }
    }
}

#[test]
fn weak_relocation_targets_stay_weak() {
    check_weak_relocation_targets_stay_weak();
}

fn check_static_self_relocations_resolve_to_the_defined_symbol() {
    for triple in [
        X86_64_LINUX,
        AARCH64_LINUX,
        X86_64_MACOS,
        AARCH64_MACOS,
        X86_64_WINDOWS,
        AARCH64_WINDOWS,
    ] {
        let record = static_self_relocation_record(triple).expect("a self-relocated static lowers");
        object::File::parse(object_bytes(&record).as_slice()).expect("the static object parses");
        assert_eq!(record.relocations().len(), 1);
        let symbol = &record.symbols()[record.relocations()[0].symbol];
        assert_eq!(symbol.name, "static");
        assert_eq!(symbol.section, Some(0));
    }
}

#[test]
fn static_self_relocations_resolve_to_the_defined_symbol() {
    check_static_self_relocations_resolve_to_the_defined_symbol();
}
