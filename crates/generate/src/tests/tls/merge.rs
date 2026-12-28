use instance::body::{Symbol, SymbolId, SymbolKind as BodySymbolKind};
use instance::constant::{Allocation, RelocTarget, Relocation};
use object::read::{ObjectSection, ObjectSymbol as _, RelocationTarget};
use object::{Architecture, BinaryFormat, Object};

use super::{generate_raw, object_bytes, rows::target_rows, tls_static_raw};
use crate::{CodeRecord, RelocKind, SectionKind};

const MERGED_TLS_BYTES: [u8; 24] = [
    1, 2, 3, 4, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0, 0,
];

fn tls_static_variant_record(triple: &str, name: &str, bytes: Vec<u8>, align: u64) -> CodeRecord {
    let mut raw = tls_static_raw(triple);
    raw.body.symbol = name.to_owned();
    raw.body.allocations[0].bytes = bytes;
    raw.body.allocations[0].align = align;
    generate_raw(raw).expect("TLS static generation succeeds")
}

fn tls_relocated_static_record(triple: &str, name: &str) -> CodeRecord {
    let mut raw = tls_static_raw(triple);
    raw.body.symbol = name.to_owned();
    raw.body.allocations = vec![Allocation {
        bytes: vec![0; 8],
        align: 8,
        mutable: false,
        relocations: vec![Relocation {
            offset: 0,
            target: RelocTarget::Symbol(SymbolId(0)),
            addend: 0,
        }],
    }];
    raw.body.symbols = vec![Symbol {
        name: "ordinary_leaf".to_owned(),
        kind: BodySymbolKind::Data,
        weak: false,
    }];
    generate_raw(raw).expect("relocated TLS static generation succeeds")
}

fn merged_tls_static_record(triple: &str) -> CodeRecord {
    let first = tls_static_variant_record(triple, "first_tls", vec![1, 2, 3, 4], 4);
    let second = tls_relocated_static_record(triple, "second_tls");
    let third = tls_relocated_static_record(triple, "third_tls");
    CodeRecord::merge(&[first, second, third]).expect("TLS records merge")
}

fn record_symbol<'a>(record: &'a CodeRecord, name: &str) -> &'a crate::SymbolRecord {
    record
        .symbols()
        .iter()
        .find(|symbol| symbol.name == name)
        .expect("the merged TLS symbol exists")
}

fn check_merged_record_layout(record: &CodeRecord) {
    let tls_index = record
        .sections()
        .iter()
        .position(|section| section.kind == SectionKind::Tls)
        .expect("the merged record has one TLS section");
    let tls = &record.sections()[tls_index];
    assert_eq!(tls.bytes, MERGED_TLS_BYTES);
    assert_eq!(tls.align, 8);
    for (name, offset, size) in [
        ("first_tls", 0, 4),
        ("second_tls", 8, 8),
        ("third_tls", 16, 8),
    ] {
        let symbol = record_symbol(record, name);
        assert_eq!(symbol.offset, offset);
        assert_eq!(symbol.size, size);
    }
    let leaf_index = record
        .symbols()
        .iter()
        .position(|symbol| symbol.name == "ordinary_leaf")
        .expect("the merged ordinary leaf import exists");
    assert_eq!(record.symbols()[leaf_index].section, None);
    let relocations = record
        .relocations()
        .iter()
        .filter(|relocation| relocation.section == tls_index)
        .collect::<Vec<_>>();
    assert_eq!(relocations.len(), 2);
    for offset in [8, 16] {
        let relocation = relocations
            .iter()
            .find(|relocation| relocation.offset == offset)
            .expect("the shifted TLS initializer relocation exists");
        assert_eq!(relocation.symbol, leaf_index);
        assert_eq!(relocation.kind, RelocKind::Abs8);
        assert_eq!(relocation.addend, 0);
    }
}

fn object_symbol<'a>(object: &'a object::File<'a>, name: &str) -> object::read::Symbol<'a, 'a> {
    object
        .symbols()
        .find(|symbol| symbol.name() == Ok(name))
        .expect("the object TLS symbol exists")
}

fn relocation_symbol_name(
    object: &object::File<'_>,
    relocation: &object::read::Relocation,
) -> String {
    let RelocationTarget::Symbol(index) = relocation.target() else {
        panic!("the TLS relocation targets a symbol")
    };
    object
        .symbol_by_index(index)
        .expect("the TLS relocation target parses")
        .name()
        .expect("the TLS relocation target has a name")
        .to_owned()
}

fn expected_imported_name(format: BinaryFormat) -> &'static str {
    if format == BinaryFormat::MachO {
        "_ordinary_leaf"
    } else {
        "ordinary_leaf"
    }
}

fn check_initializer_relocations(
    object: &object::File<'_>,
    section: &object::read::Section<'_, '_>,
    format: BinaryFormat,
) {
    let relocations = section.relocations().collect::<Vec<_>>();
    assert_eq!(relocations.len(), 2);
    for offset in [8, 16] {
        let (_, relocation) = relocations
            .iter()
            .find(|(actual, _)| *actual == offset)
            .expect("the shifted object TLS initializer relocation exists");
        assert_eq!(relocation.addend(), 0);
        assert_eq!(
            relocation_symbol_name(object, relocation),
            expected_imported_name(format)
        );
    }
}

fn check_non_macho_merged_object(object: &object::File<'_>, format: BinaryFormat) {
    let tls_name = if format == BinaryFormat::Coff {
        ".tls$"
    } else {
        ".tdata"
    };
    let expected_kind = if format == BinaryFormat::Coff {
        object::SectionKind::Data
    } else {
        object::SectionKind::Tls
    };
    let section = object
        .sections()
        .find(|section| section.kind() == expected_kind && section.name() == Ok(tls_name))
        .expect("the merged TLS object section exists");
    assert_eq!(
        section.data().expect("the merged TLS section has data"),
        MERGED_TLS_BYTES
    );
    for (name, offset, size) in [
        ("first_tls", 0, 4),
        ("second_tls", 8, 8),
        ("third_tls", 16, 8),
    ] {
        let symbol = object_symbol(object, name);
        let expected_symbol_kind = if format == BinaryFormat::Coff {
            object::SymbolKind::Data
        } else {
            object::SymbolKind::Tls
        };
        assert_eq!(symbol.kind(), expected_symbol_kind);
        assert_eq!(symbol.section_index(), Some(section.index()));
        assert_eq!(symbol.address(), section.address() + offset);
        if format != BinaryFormat::Coff {
            assert_eq!(symbol.size(), size);
        }
    }
    check_initializer_relocations(object, &section, format);
}

fn check_macho_tls_symbols(
    object: &object::File<'_>,
    thread_data: &object::read::Section<'_, '_>,
    thread_vars: &object::read::Section<'_, '_>,
) {
    for (name, offset) in [("_first_tls", 0), ("_second_tls", 24), ("_third_tls", 48)] {
        let tlv = object_symbol(object, name);
        assert_eq!(tlv.kind(), object::SymbolKind::Tls);
        assert_eq!(tlv.section_index(), Some(thread_vars.index()));
        assert_eq!(tlv.address(), thread_vars.address() + offset);
    }
    for (name, offset) in [
        ("_first_tls$tlv$init", 0),
        ("_second_tls$tlv$init", 8),
        ("_third_tls$tlv$init", 16),
    ] {
        let init = object_symbol(object, name);
        assert_eq!(init.kind(), object::SymbolKind::Tls);
        assert!(init.is_local());
        assert_eq!(init.section_index(), Some(thread_data.index()));
        assert_eq!(init.address(), thread_data.address() + offset);
    }
}

fn check_macho_thread_vars_relocations(
    object: &object::File<'_>,
    thread_vars: &object::read::Section<'_, '_>,
) {
    let relocations = thread_vars.relocations().collect::<Vec<_>>();
    assert_eq!(relocations.len(), 6);
    for (offset, name) in [
        (0, "__tlv_bootstrap"),
        (16, "_first_tls$tlv$init"),
        (24, "__tlv_bootstrap"),
        (40, "_second_tls$tlv$init"),
        (48, "__tlv_bootstrap"),
        (64, "_third_tls$tlv$init"),
    ] {
        let (_, relocation) = relocations
            .iter()
            .find(|(actual, _)| *actual == offset)
            .expect("the merged TLS variables relocation exists");
        assert_eq!(relocation.addend(), 0);
        assert_eq!(relocation_symbol_name(object, relocation), name);
    }
}

fn check_macho_merged_object(object: &object::File<'_>) {
    let thread_data = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::Tls && section.name() == Ok("__thread_data")
        })
        .expect("the merged Mach-O TLS data section exists");
    assert_eq!(
        thread_data
            .data()
            .expect("the Mach-O TLS data section has data"),
        MERGED_TLS_BYTES
    );
    let thread_vars = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::TlsVariables
                && section.name() == Ok("__thread_vars")
        })
        .expect("the merged Mach-O TLS variables section exists");
    assert_eq!(thread_vars.size(), 72);
    check_macho_tls_symbols(object, &thread_data, &thread_vars);
    check_initializer_relocations(object, &thread_data, BinaryFormat::MachO);
    check_macho_thread_vars_relocations(object, &thread_vars);
}

fn check_merged_tls_object_matches_target_oracle(
    triple: &str,
    format: BinaryFormat,
    architecture: Architecture,
) {
    let record = merged_tls_static_record(triple);
    check_merged_record_layout(&record);
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the merged TLS object parses");
    assert_eq!(object.format(), format);
    assert_eq!(object.architecture(), architecture);
    if format == BinaryFormat::MachO {
        check_macho_merged_object(&object);
    } else {
        check_non_macho_merged_object(&object, format);
    }
}

fn check_merged_tls_objects_match_target_oracles() {
    for (triple, format, architecture) in target_rows() {
        check_merged_tls_object_matches_target_oracle(triple, format, architecture);
    }
}

#[test]
fn merged_tls_objects_match_target_oracles() {
    check_merged_tls_objects_match_target_oracles();
}
