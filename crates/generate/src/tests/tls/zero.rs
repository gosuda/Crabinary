use object::read::{ObjectSection, ObjectSymbol as _, RelocationFlags, RelocationTarget};
use object::{Architecture, BinaryFormat, Object, macho};

use super::{generate_raw, object_bytes, rows::target_rows, tls_static_raw};
use crate::CodeRecord;

fn zero_tls_static_record(triple: &str) -> CodeRecord {
    let mut raw = tls_static_raw(triple);
    raw.body.allocations[0].bytes = vec![0; 8];
    raw.body.allocations[0].align = 8;
    generate_raw(raw).expect("zero TLS static generation succeeds")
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

fn check_macho_zero_tls_object(object: &object::File<'_>, architecture: Architecture) {
    let bss = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::UninitializedTls
                && section.segment_name() == Ok(Some("__DATA"))
                && section.name() == Ok("__thread_bss")
        })
        .expect("the Mach-O zero TLS section exists");
    assert_eq!(bss.size(), 8);
    assert_eq!(bss.align(), 8);
    assert!(
        !object.sections().any(|section| {
            section.kind() == object::SectionKind::Tls && section.name() == Ok("__thread_data")
        }),
        "zero TLS statics do not use initialized Mach-O thread data"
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
        .expect("the Mach-O zero TLS initializer symbol exists");
    assert_eq!(init.kind(), object::SymbolKind::Tls);
    assert_eq!(init.section_index(), Some(bss.index()));
    let r_type = match architecture {
        Architecture::X86_64 => macho::X86_64_RELOC_UNSIGNED,
        Architecture::Aarch64 => macho::ARM64_RELOC_UNSIGNED,
        _ => panic!("the Mach-O zero TLS target is x86-64 or AArch64"),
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
            .expect("the Mach-O zero TLS relocation exists");
        assert_eq!(relocation.flags(), flags);
        assert_eq!(relocation.addend(), 0);
        assert_eq!(relocation_symbol_name(object, relocation), name);
    }
}

fn check_zero_tls_object(
    object: &object::File<'_>,
    format: BinaryFormat,
    architecture: Architecture,
) {
    match format {
        BinaryFormat::Elf => {
            let bss = object
                .sections()
                .find(|section| {
                    section.kind() == object::SectionKind::UninitializedTls
                        && section.name() == Ok(".tbss")
                })
                .expect("the ELF zero TLS section exists");
            assert_eq!(bss.size(), 8);
            assert_eq!(bss.align(), 8);
            assert!(
                !object.sections().any(|section| {
                    section.kind() == object::SectionKind::Tls && section.name() == Ok(".tdata")
                }),
                "zero TLS statics do not use initialized ELF TLS data"
            );
            let symbol = object
                .symbols()
                .find(|symbol| symbol.name() == Ok("static"))
                .expect("the ELF zero TLS symbol exists");
            assert_eq!(symbol.kind(), object::SymbolKind::Tls);
            assert_eq!(symbol.section_index(), Some(bss.index()));
        }
        BinaryFormat::Coff => {
            let section = object
                .sections()
                .find(|section| section.name() == Ok(".tls$"))
                .expect("the COFF TLS data section exists");
            assert_eq!(section.kind(), object::SectionKind::Data);
            assert_eq!(
                section.data().expect("the COFF TLS data section has data"),
                [0; 8]
            );
            let symbol = object
                .symbols()
                .find(|symbol| symbol.name() == Ok("static"))
                .expect("the COFF zero TLS symbol exists");
            assert_eq!(symbol.kind(), object::SymbolKind::Data);
            assert_eq!(symbol.section_index(), Some(section.index()));
        }
        BinaryFormat::MachO => check_macho_zero_tls_object(object, architecture),
        _ => panic!("the TLS target format is ELF, COFF or Mach-O"),
    }
}

fn check_zero_tls_objects_match_target_oracles() {
    for (triple, format, architecture) in target_rows() {
        let record = zero_tls_static_record(triple);
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the zero TLS object parses");
        assert_eq!(object.format(), format);
        assert_eq!(object.architecture(), architecture);
        check_zero_tls_object(&object, format, architecture);
    }
}

fn zero_tls_variant_record(triple: &str, name: &str, len: usize, align: u64) -> CodeRecord {
    let mut raw = tls_static_raw(triple);
    raw.body.symbol = name.to_owned();
    raw.body.allocations[0].bytes = vec![0; len];
    raw.body.allocations[0].align = align;
    generate_raw(raw).expect("zero TLS variant generation succeeds")
}

fn merged_zero_tls_record(triple: &str) -> CodeRecord {
    let first = zero_tls_variant_record(triple, "first_zero", 4, 4);
    let second = zero_tls_variant_record(triple, "second_zero", 8, 8);
    CodeRecord::merge(&[first, second]).expect("zero TLS records merge")
}

fn check_merged_zero_tls_record(record: &CodeRecord, format: BinaryFormat) {
    assert_eq!(record.sections().len(), 1);
    let section = &record.sections()[0];
    let kind = if format == BinaryFormat::Coff {
        crate::SectionKind::Tls
    } else {
        crate::SectionKind::UninitializedTls
    };
    assert_eq!(section.kind, kind);
    assert_eq!(section.bytes, [0; 16]);
    assert_eq!(section.align, 8);
    for (name, offset, size) in [("first_zero", 0, 4), ("second_zero", 8, 8)] {
        let symbol = record
            .symbols()
            .iter()
            .find(|symbol| symbol.name == name)
            .expect("the merged zero TLS symbol exists");
        assert_eq!(symbol.section, Some(0));
        assert_eq!(symbol.offset, offset);
        assert_eq!(symbol.size, size);
    }
}

fn check_merged_macho_zero_tls_object(object: &object::File<'_>) {
    let bss = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::UninitializedTls
                && section.segment_name() == Ok(Some("__DATA"))
                && section.name() == Ok("__thread_bss")
        })
        .expect("the merged Mach-O zero TLS section exists");
    assert_eq!(bss.size(), 16);
    assert_eq!(bss.align(), 8);
    let thread_vars = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::TlsVariables
                && section.segment_name() == Ok(Some("__DATA"))
                && section.name() == Ok("__thread_vars")
        })
        .expect("the merged Mach-O TLS variables section exists");
    assert_eq!(thread_vars.size(), 48);
    assert_eq!(thread_vars.relocations().count(), 4);
    for (name, offset) in [("_first_zero", 0), ("_second_zero", 8)] {
        let tlv = object
            .symbols()
            .find(|symbol| symbol.name() == Ok(name))
            .expect("the merged Mach-O TLS variable symbol exists");
        assert_eq!(tlv.section_index(), Some(thread_vars.index()));
        let init_name = format!("{name}$tlv$init");
        let init = object
            .symbols()
            .find(|symbol| symbol.name() == Ok(init_name.as_str()))
            .expect("the merged Mach-O zero TLS initializer symbol exists");
        assert_eq!(init.section_index(), Some(bss.index()));
        assert_eq!(init.address(), bss.address() + offset);
    }
}

fn check_merged_zero_tls_object(object: &object::File<'_>, format: BinaryFormat) {
    match format {
        BinaryFormat::Elf => {
            let bss = object
                .sections()
                .find(|section| {
                    section.kind() == object::SectionKind::UninitializedTls
                        && section.name() == Ok(".tbss")
                })
                .expect("the merged ELF zero TLS section exists");
            assert_eq!(bss.size(), 16);
            assert_eq!(bss.align(), 8);
            for (name, offset, size) in [("first_zero", 0, 4), ("second_zero", 8, 8)] {
                let symbol = object
                    .symbols()
                    .find(|symbol| symbol.name() == Ok(name))
                    .expect("the merged ELF zero TLS symbol exists");
                assert_eq!(symbol.section_index(), Some(bss.index()));
                assert_eq!(symbol.address(), bss.address() + offset);
                assert_eq!(symbol.size(), size);
            }
        }
        BinaryFormat::Coff => {
            let section = object
                .sections()
                .find(|section| section.name() == Ok(".tls$"))
                .expect("the merged COFF TLS data section exists");
            assert_eq!(section.kind(), object::SectionKind::Data);
            assert_eq!(
                section
                    .data()
                    .expect("the merged COFF TLS section has data"),
                [0; 16]
            );
            for (name, offset) in [("first_zero", 0), ("second_zero", 8)] {
                let symbol = object
                    .symbols()
                    .find(|symbol| symbol.name() == Ok(name))
                    .expect("the merged COFF zero TLS symbol exists");
                assert_eq!(symbol.section_index(), Some(section.index()));
                assert_eq!(symbol.address(), section.address() + offset);
            }
        }
        BinaryFormat::MachO => check_merged_macho_zero_tls_object(object),
        _ => panic!("the TLS target format is ELF, COFF or Mach-O"),
    }
}

fn check_merged_zero_tls_objects_match_target_oracles() {
    for (triple, format, architecture) in target_rows() {
        let record = merged_zero_tls_record(triple);
        check_merged_zero_tls_record(&record, format);
        let bytes = object_bytes(&record);
        let object =
            object::File::parse(bytes.as_slice()).expect("the merged zero TLS object parses");
        assert_eq!(object.format(), format);
        assert_eq!(object.architecture(), architecture);
        check_merged_zero_tls_object(&object, format);
    }
}

#[test]
fn zero_tls_objects_match_target_oracles() {
    check_zero_tls_objects_match_target_oracles();
}

#[test]
fn merged_zero_tls_objects_match_target_oracles() {
    check_merged_zero_tls_objects_match_target_oracles();
}
