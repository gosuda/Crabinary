use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _, RelocationFlags, RelocationTarget};
use object::{Architecture, BinaryFormat, Object, elf, macho, pe};

use super::{
    object_bytes, options, raw, record as generation_record,
    static_record as static_generation_record,
};
use crate::record::{MachOTarget, MachOVersionCommand, ObjectFormat};
use crate::{CodeRecord, generate};

const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_IOS_SIM: &str = "x86_64-apple-ios";
const AARCH64_IOS: &str = "aarch64-apple-ios";
const AARCH64_IOS_SIM: &str = "aarch64-apple-ios-sim";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn macho_aarch64_format() -> ObjectFormat {
    ObjectFormat::macho(
        Architecture::Aarch64,
        MachOTarget::new(
            macho::PLATFORM_MACOS,
            macho::Version(0),
            MachOVersionCommand::MinMacOS,
        ),
    )
}

fn relocation_object(format: ObjectFormat, kind: crate::RelocKind) -> Vec<u8> {
    let section = crate::SectionRecord {
        name: ".text".to_owned(),
        kind: crate::SectionKind::Text,
        align: 4,
        bytes: vec![0; 4],
    };
    let symbol = crate::SymbolRecord {
        name: "external".to_owned(),
        kind: crate::SymbolKind::Data,
        linkage: crate::SymbolLinkage::Import,
        section: None,
        offset: 0,
        size: 0,
    };
    let relocation = crate::RelocationRecord {
        section: 0,
        offset: 0,
        symbol: 0,
        kind,
        addend: 0,
    };
    CodeRecord::new(format, vec![section], vec![symbol], vec![relocation])
        .emit()
        .expect("the synthetic relocation record emits an object")
}

fn instruction_at(bytes: &[u8], offset: u64) -> Option<u32> {
    let start = usize::try_from(offset).ok()?;
    let end = start.checked_add(4)?;
    let bytes = bytes.get(start..end)?;
    Some(u32::from_le_bytes([bytes[0], bytes[1], bytes[2], bytes[3]]))
}

fn adrp(instruction: u32) -> bool {
    instruction & 0x9f00_0000 == 0x9000_0000
}

fn ldr64_unsigned_immediate(instruction: u32) -> bool {
    instruction & 0xffc0_0000 == 0xf940_0000
}

fn check_aarch64_coff_indirection_is_closed(bytes: &[u8]) {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let text = object
        .sections()
        .find(|section| section.name() == Ok(".text"))
        .expect("the object has a text section");
    let mut page_target = None;
    let mut offset_target = None;
    for (offset, relocation) in text.relocations() {
        let RelocationFlags::Coff { typ } = relocation.flags() else {
            continue;
        };
        if typ != pe::IMAGE_REL_ARM64_PAGEBASE_REL21 && typ != pe::IMAGE_REL_ARM64_PAGEOFFSET_12L {
            continue;
        }
        let RelocationTarget::Symbol(index) = relocation.target() else {
            panic!("the instruction-pair relocation targets a symbol");
        };
        let target = if typ == pe::IMAGE_REL_ARM64_PAGEBASE_REL21 {
            &mut page_target
        } else {
            &mut offset_target
        };
        assert!(target.replace((index, offset)).is_none());
    }
    let (index, page_offset) = page_target.expect("the ADRP relocation exists");
    let (load_index, load_offset) = offset_target.expect("the LDR relocation exists");
    assert_eq!(index, load_index);
    let text_bytes = text.data().expect("the text section has data");
    assert!(adrp(
        instruction_at(text_bytes, page_offset).expect("the ADRP bytes exist")
    ));
    assert!(ldr64_unsigned_immediate(
        instruction_at(text_bytes, load_offset).expect("the LDR bytes exist")
    ));
    let cell = object
        .symbol_by_index(index)
        .expect("the indirection target parses");
    assert!(!cell.is_undefined());
    assert_eq!(cell.kind(), object::SymbolKind::Data);
    let section_index = cell
        .section_index()
        .expect("the indirection target is defined in a section");
    let section = object
        .section_by_index(section_index)
        .expect("the indirection section parses");
    assert_eq!(
        section.data().expect("the indirection section has data"),
        [0; 8]
    );
    assert!(section.relocations().any(|(offset, relocation)| {
        offset == 0
            && relocation.flags()
                == RelocationFlags::Coff {
                    typ: pe::IMAGE_REL_ARM64_ADDR64,
                }
            && matches!(relocation.target(), RelocationTarget::Symbol(index) if {
                object
                    .symbol_by_index(index)
                    .ok()
                    .and_then(|symbol| symbol.name().ok())
                    == Some("callee")
            })
    }));
}

fn relocation_encodings(bytes: &[u8]) -> Vec<RelocationFlags> {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    object
        .sections()
        .flat_map(|section| section.relocations())
        .map(|(_, relocation)| relocation.flags())
        .collect()
}

fn section_names(bytes: &[u8]) -> Vec<(Option<String>, String)> {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    object
        .sections()
        .map(|section| {
            (
                section.segment_name().unwrap().map(str::to_owned),
                section.name().unwrap().to_owned(),
            )
        })
        .collect()
}

fn macho_build_platform(bytes: &[u8]) -> macho::Platform {
    let file = object::read::macho::MachOFile64::parse(bytes)
        .expect("the emitted bytes parse as a 64-bit Mach-O object");
    let (command, _) = file
        .build_version()
        .expect("the build-version command parses")
        .expect("the object carries a build-version command");
    command.platform.get(object::Endianness::Little)
}

fn macho_header_flags(bytes: &[u8]) -> u32 {
    assert!(bytes.len() >= 28);
    u32::from_le_bytes([bytes[24], bytes[25], bytes[26], bytes[27]])
}

fn symbol_names(bytes: &[u8]) -> Vec<String> {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    object
        .symbols()
        .map(|symbol| symbol.name().unwrap().to_owned())
        .collect()
}

fn shape(bytes: &[u8]) -> (BinaryFormat, Architecture, usize) {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let relocations = object
        .sections()
        .flat_map(|section| section.relocations())
        .count();
    (object.format(), object.architecture(), relocations)
}

fn check_macho_generation_emits_macho_object_evidence() {
    for (triple, architecture) in [
        (X86_64_MACOS, Architecture::X86_64),
        (AARCH64_MACOS, Architecture::Aarch64),
        (X86_64_IOS_SIM, Architecture::X86_64),
        (AARCH64_IOS, Architecture::Aarch64),
        (AARCH64_IOS_SIM, Architecture::Aarch64),
    ] {
        let record = generation_record(triple).expect("Mach-O generation succeeds");
        let (format, actual, relocations) = shape(&object_bytes(&record));
        assert_eq!((format, actual), (BinaryFormat::MachO, architecture));
        assert!(relocations > 0);
    }
}

fn check_x86_64_coff_generation_emits_coff_object_evidence() {
    let record = generation_record(X86_64_WINDOWS).expect("x86-64 COFF generation succeeds");
    let (format, architecture, relocations) = shape(&object_bytes(&record));
    assert_eq!(
        (format, architecture),
        (BinaryFormat::Coff, Architecture::X86_64)
    );
    assert!(relocations > 0);
    let static_record =
        static_generation_record(X86_64_WINDOWS).expect("x86-64 COFF static generation succeeds");
    let (static_format, static_architecture, _) = shape(&object_bytes(&static_record));
    assert_eq!(
        (static_format, static_architecture),
        (BinaryFormat::Coff, Architecture::X86_64)
    );
    let bytes = object_bytes(&record);
    assert!(
        relocation_encodings(&bytes).contains(&RelocationFlags::Coff {
            typ: pe::IMAGE_REL_AMD64_REL32,
        })
    );
}

fn check_aarch64_coff_generation_emits_coff_object_evidence() {
    let record = generation_record(AARCH64_WINDOWS).expect("AArch64 COFF generation succeeds");
    let (format, architecture, relocations) = shape(&object_bytes(&record));
    assert_eq!(
        (format, architecture),
        (BinaryFormat::Coff, Architecture::Aarch64)
    );
    assert!(relocations > 0);
    let bytes = object_bytes(&record);
    check_aarch64_coff_indirection_is_closed(&bytes);
    let static_record =
        static_generation_record(AARCH64_WINDOWS).expect("AArch64 COFF static generation succeeds");
    let (static_format, static_architecture, _) = shape(&object_bytes(&static_record));
    assert_eq!(
        (static_format, static_architecture),
        (BinaryFormat::Coff, Architecture::Aarch64)
    );
}

fn check_macho_objects_carry_apple_target_evidence() {
    for (triple, platform) in [
        (AARCH64_MACOS, macho::PLATFORM_MACOS),
        (AARCH64_IOS_SIM, macho::PLATFORM_IOSSIMULATOR),
    ] {
        let record = generation_record(triple).expect("Mach-O generation succeeds");
        let bytes = object_bytes(&record);
        assert_eq!(macho_build_platform(&bytes), platform);
    }
    for triple in [
        X86_64_MACOS,
        AARCH64_MACOS,
        X86_64_IOS_SIM,
        AARCH64_IOS,
        AARCH64_IOS_SIM,
    ] {
        let record = generation_record(triple).expect("Mach-O generation succeeds");
        let bytes = object_bytes(&record);
        assert_ne!(
            macho_header_flags(&bytes) & macho::MH_SUBSECTIONS_VIA_SYMBOLS.0,
            0
        );
    }
}

fn check_macho_sections_and_symbols_use_macho_conventions() {
    let record = generation_record(AARCH64_MACOS).expect("Mach-O generation succeeds");
    let bytes = object_bytes(&record);
    let sections = section_names(&bytes);
    assert!(
        sections
            .iter()
            .any(|(segment, name)| segment.as_deref() == Some("__TEXT") && name == "__text")
    );
    assert!(!sections.iter().any(|(_, name)| name == ".text"));
    let static_record =
        static_generation_record(AARCH64_MACOS).expect("Mach-O static generation succeeds");
    let static_sections = section_names(&object_bytes(&static_record));
    assert!(
        static_sections
            .iter()
            .any(|(segment, name)| segment.as_deref() == Some("__TEXT") && name == "__const")
    );
    assert!(!static_sections.iter().any(|(_, name)| name == ".rodata"));
    let symbols = symbol_names(&bytes);
    assert!(symbols.iter().any(|name| name == "_callee"));
    assert!(!symbols.iter().any(|name| name == "callee"));
}

fn check_aarch64_got_relocations_use_target_object_encodings() {
    let cases = [
        (
            ObjectFormat::ELF_AARCH64,
            crate::RelocKind::Aarch64AdrGotPage21,
            RelocationFlags::Elf {
                r_type: elf::R_AARCH64_ADR_GOT_PAGE,
            },
        ),
        (
            ObjectFormat::ELF_AARCH64,
            crate::RelocKind::Aarch64Ld64GotLo12Nc,
            RelocationFlags::Elf {
                r_type: elf::R_AARCH64_LD64_GOT_LO12_NC,
            },
        ),
        (
            macho_aarch64_format(),
            crate::RelocKind::Aarch64AdrGotPage21,
            RelocationFlags::MachO {
                r_type: macho::ARM64_RELOC_GOT_LOAD_PAGE21,
                r_pcrel: true,
                r_length: 2,
            },
        ),
        (
            macho_aarch64_format(),
            crate::RelocKind::Aarch64Ld64GotLo12Nc,
            RelocationFlags::MachO {
                r_type: macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12,
                r_pcrel: false,
                r_length: 2,
            },
        ),
    ];
    for (format, kind, expected) in cases {
        assert_eq!(
            relocation_encodings(&relocation_object(format, kind)),
            [expected]
        );
    }
}

fn check_a_custom_macho_section_has_no_product_lowering() {
    let raw = raw(AARCH64_MACOS, true);
    let pin = raw.pin;
    let mut raw = raw;
    raw.body.section = Some(".text.custom".to_owned());
    let (body, abis) = verify(raw, &pin).expect("the sectioned instance verifies");
    assert!(generate(body, abis, options()).is_err());
}

#[test]
fn macho_generation_emits_macho_object_evidence() {
    check_macho_generation_emits_macho_object_evidence();
}

#[test]
fn x86_64_coff_generation_emits_coff_object_evidence() {
    check_x86_64_coff_generation_emits_coff_object_evidence();
}

#[test]
fn aarch64_coff_generation_emits_coff_object_evidence() {
    check_aarch64_coff_generation_emits_coff_object_evidence();
}

#[test]
fn macho_objects_carry_apple_target_evidence() {
    check_macho_objects_carry_apple_target_evidence();
}

#[test]
fn macho_sections_and_symbols_use_macho_conventions() {
    check_macho_sections_and_symbols_use_macho_conventions();
}

#[test]
fn aarch64_got_relocations_use_target_object_encodings() {
    check_aarch64_got_relocations_use_target_object_encodings();
}

#[test]
fn a_custom_macho_section_has_no_product_lowering() {
    check_a_custom_macho_section_has_no_product_lowering();
}
