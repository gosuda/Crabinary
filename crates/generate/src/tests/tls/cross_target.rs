use object::{Architecture, BinaryFormat, Object, elf, macho, pe};

use super::*;

fn target_rows() -> [(&'static str, BinaryFormat, Architecture); 10] {
    [
        (X86_64_LINUX, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_LINUX, BinaryFormat::Elf, Architecture::Aarch64),
        (
            "x86_64-linux-android",
            BinaryFormat::Elf,
            Architecture::X86_64,
        ),
        (
            "aarch64-linux-android",
            BinaryFormat::Elf,
            Architecture::Aarch64,
        ),
        (X86_64_WINDOWS, BinaryFormat::Coff, Architecture::X86_64),
        (X86_64_MACOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_MACOS, BinaryFormat::MachO, Architecture::Aarch64),
        (
            "x86_64-apple-ios",
            BinaryFormat::MachO,
            Architecture::X86_64,
        ),
        (
            "aarch64-apple-ios",
            BinaryFormat::MachO,
            Architecture::Aarch64,
        ),
        (
            "aarch64-apple-ios-sim",
            BinaryFormat::MachO,
            Architecture::Aarch64,
        ),
    ]
}

fn relocation_offset(
    relocations: &[RelocationEvidence],
    name: &str,
    flags: RelocationFlags,
    addend: i64,
) -> Option<u64> {
    relocations
        .iter()
        .find(|(actual_name, actual_flags, actual_addend, _)| {
            actual_name == name && *actual_flags == flags && *actual_addend == addend
        })
        .map(|(_, _, _, offset)| *offset)
}

type RelocationEvidence = (String, RelocationFlags, i64, u64);

fn x86_elf_function_relocations_match(relocations: &[RelocationEvidence]) -> bool {
    let tls = relocation_offset(
        relocations,
        "tls_variable",
        RelocationFlags::Elf {
            r_type: elf::R_X86_64_TLSGD,
        },
        -4,
    );
    let plt = relocation_offset(
        relocations,
        "__tls_get_addr",
        RelocationFlags::Elf {
            r_type: elf::R_X86_64_PLT32,
        },
        -4,
    );
    relocations.len() == 2 && tls.zip(plt).is_some_and(|(tls, plt)| plt == tls + 8)
}

fn aarch64_elf_function_relocations_match(relocations: &[RelocationEvidence]) -> bool {
    let offsets = [
        elf::R_AARCH64_TLSDESC_ADR_PAGE21,
        elf::R_AARCH64_TLSDESC_LD64_LO12,
        elf::R_AARCH64_TLSDESC_ADD_LO12,
        elf::R_AARCH64_TLSDESC_CALL,
    ]
    .into_iter()
    .map(|r_type| {
        relocation_offset(
            relocations,
            "tls_variable",
            RelocationFlags::Elf { r_type },
            0,
        )
    })
    .collect::<Option<Vec<_>>>();
    relocations.len() == 4
        && offsets.is_some_and(|offsets| offsets.windows(2).all(|pair| pair[1] == pair[0] + 4))
}

fn x86_coff_function_relocations_match(relocations: &[RelocationEvidence]) -> bool {
    let index = relocation_offset(
        relocations,
        "_tls_index",
        RelocationFlags::Coff {
            typ: pe::IMAGE_REL_AMD64_REL32,
        },
        -4,
    );
    let variable = relocation_offset(
        relocations,
        "tls_variable",
        RelocationFlags::Coff {
            typ: pe::IMAGE_REL_AMD64_SECREL,
        },
        0,
    );
    relocations.len() == 2
        && index
            .zip(variable)
            .is_some_and(|(index, variable)| variable == index + 20)
}

fn x86_macho_function_relocations_match(relocations: &[RelocationEvidence]) -> bool {
    relocations.len() == 1
        && relocation_offset(
            relocations,
            "_tls_variable",
            RelocationFlags::MachO {
                r_type: macho::X86_64_RELOC_TLV,
                r_pcrel: true,
                r_length: 2,
            },
            -4,
        )
        .is_some()
}

fn aarch64_macho_function_relocations_match(relocations: &[RelocationEvidence]) -> bool {
    let page = relocation_offset(
        relocations,
        "_tls_variable",
        RelocationFlags::MachO {
            r_type: macho::ARM64_RELOC_TLVP_LOAD_PAGE21,
            r_pcrel: true,
            r_length: 2,
        },
        0,
    );
    let pageoff = relocation_offset(
        relocations,
        "_tls_variable",
        RelocationFlags::MachO {
            r_type: macho::ARM64_RELOC_TLVP_LOAD_PAGEOFF12,
            r_pcrel: false,
            r_length: 2,
        },
        0,
    );
    relocations.len() == 2
        && page
            .zip(pageoff)
            .is_some_and(|(page, pageoff)| pageoff == page + 4)
}

fn function_relocations_match(
    format: BinaryFormat,
    architecture: Architecture,
    relocations: &[RelocationEvidence],
) -> bool {
    match (format, architecture) {
        (BinaryFormat::Elf, Architecture::X86_64) => {
            x86_elf_function_relocations_match(relocations)
        }
        (BinaryFormat::Elf, Architecture::Aarch64) => {
            aarch64_elf_function_relocations_match(relocations)
        }
        (BinaryFormat::Coff, Architecture::X86_64) => {
            x86_coff_function_relocations_match(relocations)
        }
        (BinaryFormat::MachO, Architecture::X86_64) => {
            x86_macho_function_relocations_match(relocations)
        }
        (BinaryFormat::MachO, Architecture::Aarch64) => {
            aarch64_macho_function_relocations_match(relocations)
        }
        _ => false,
    }
}

fn check_function_relocations(
    triple: &str,
    format: BinaryFormat,
    architecture: Architecture,
    relocations: &[RelocationEvidence],
) {
    assert!(
        function_relocations_match(format, architecture, relocations),
        "{triple} TLS function relocations do not match the {format:?}/{architecture:?} oracle: {relocations:?}"
    );
}

fn check_tls_function_cross_target_objects_match_format_oracles() {
    for (triple, format, architecture) in target_rows() {
        let record = tls_function_record(triple, SymbolKind::ThreadLocal, false)
            .expect("cross-target TLS function generation succeeds");
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the TLS object parses");
        assert_eq!(object.format(), format);
        assert_eq!(object.architecture(), architecture);
        check_function_relocations(triple, format, architecture, &object_relocations(&bytes));
    }
}

fn relocation_symbol_name<'a>(
    object: &object::File<'a>,
    relocation: &object::read::Relocation,
) -> &'a str {
    let RelocationTarget::Symbol(index) = relocation.target() else {
        panic!("the TLS relocation targets a symbol")
    };
    object
        .symbol_by_index(index)
        .expect("the relocation target symbol parses")
        .name()
        .expect("the relocation target symbol has a name")
}

fn check_macho_static_object(object: &object::File<'_>, architecture: Architecture) {
    let thread_data = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::Tls
                && section.segment_name() == Ok(Some("__DATA"))
                && section.name() == Ok("__thread_data")
        })
        .expect("the Mach-O TLS data section exists");
    assert_eq!(
        thread_data.data().expect("the TLS data section has data"),
        [1, 2, 3, 4]
    );
    let thread_vars = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::TlsVariables
                && section.segment_name() == Ok(Some("__DATA"))
                && section.name() == Ok("__thread_vars")
        })
        .expect("the Mach-O TLS variables section exists");
    let tlv = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("_static"))
        .expect("the Mach-O TLS variable symbol exists");
    assert_eq!(tlv.kind(), object::SymbolKind::Tls);
    assert_eq!(tlv.section_index(), Some(thread_vars.index()));
    let init = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("_static$tlv$init"))
        .expect("the Mach-O TLS initializer symbol exists");
    assert_eq!(init.kind(), object::SymbolKind::Tls);
    assert_eq!(init.section_index(), Some(thread_data.index()));
    let r_type = match architecture {
        Architecture::X86_64 => macho::X86_64_RELOC_UNSIGNED,
        Architecture::Aarch64 => macho::ARM64_RELOC_UNSIGNED,
        _ => panic!("the Mach-O TLS target is x86-64 or AArch64"),
    };
    let flags = RelocationFlags::MachO {
        r_type,
        r_pcrel: false,
        r_length: 3,
    };
    let relocations = thread_vars.relocations().collect::<Vec<_>>();
    assert_eq!(relocations.len(), 2);
    for (offset, name) in [(0, "__tlv_bootstrap"), (16, "_static$tlv$init")] {
        let (_, relocation) = relocations
            .iter()
            .find(|(actual, _)| *actual == offset)
            .expect("the Mach-O thread-vars relocation exists");
        assert_eq!(relocation.flags(), flags);
        assert_eq!(relocation.addend(), 0);
        assert_eq!(relocation_symbol_name(object, relocation), name);
    }
}

fn check_static_object(
    object: &object::File<'_>,
    format: BinaryFormat,
    architecture: Architecture,
) {
    match format {
        BinaryFormat::Elf => {
            let section = object
                .sections()
                .find(|section| {
                    section.kind() == object::SectionKind::Tls && section.name() == Ok(".tdata")
                })
                .expect("the ELF TLS data section exists");
            assert_eq!(
                section.data().expect("the TLS data section has data"),
                [1, 2, 3, 4]
            );
            let symbol = object
                .symbols()
                .find(|symbol| symbol.name() == Ok("static"))
                .expect("the ELF TLS static symbol exists");
            assert_eq!(symbol.kind(), object::SymbolKind::Tls);
            assert_eq!(symbol.section_index(), Some(section.index()));
        }
        BinaryFormat::Coff => {
            let section = object
                .sections()
                .find(|section| section.name() == Ok(".tls$"))
                .expect("the COFF TLS data section exists");
            assert_eq!(section.kind(), object::SectionKind::Data);
            assert_eq!(
                section.data().expect("the TLS data section has data"),
                [1, 2, 3, 4]
            );
            let symbol = object
                .symbols()
                .find(|symbol| symbol.name() == Ok("static"))
                .expect("the COFF TLS static symbol exists");
            assert_eq!(symbol.kind(), object::SymbolKind::Data);
            assert_eq!(symbol.section_index(), Some(section.index()));
        }
        BinaryFormat::MachO => check_macho_static_object(object, architecture),
        _ => panic!("the TLS target format is ELF, COFF or Mach-O"),
    }
}

fn check_tls_static_cross_target_objects_match_format_oracles() {
    for (triple, format, architecture) in target_rows() {
        let record =
            tls_static_record(triple).expect("cross-target TLS static generation succeeds");
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the TLS static object parses");
        assert_eq!(object.format(), format);
        assert_eq!(object.architecture(), architecture);
        check_static_object(&object, format, architecture);
    }
}

fn wrong_relocation(offset: u64) -> RelocationEvidence {
    (
        "wrong".to_owned(),
        RelocationFlags::Elf {
            r_type: elf::RelocationType(0),
        },
        0,
        offset,
    )
}

fn check_function_relocation_pair_lookup_misses_are_rejected() {
    let wrong_pair = [wrong_relocation(0), wrong_relocation(8)];
    assert!(!x86_elf_function_relocations_match(&wrong_pair));
    assert!(!x86_coff_function_relocations_match(&wrong_pair));
    assert!(!aarch64_macho_function_relocations_match(&wrong_pair));
}

#[test]
fn function_relocation_pair_lookup_misses_are_rejected() {
    check_function_relocation_pair_lookup_misses_are_rejected();
}

#[test]
fn tls_function_cross_target_objects_match_format_oracles() {
    check_tls_function_cross_target_objects_match_format_oracles();
}

#[test]
fn tls_static_cross_target_objects_match_format_oracles() {
    check_tls_static_cross_target_objects_match_format_oracles();
}
