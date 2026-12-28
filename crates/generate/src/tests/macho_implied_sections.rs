use instance::body::{Symbol, SymbolId, SymbolKind as BodySymbolKind};
use instance::constant::{RelocTarget as ConstantRelocTarget, Relocation};
use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _, RelocationTarget};
use object::{BinaryFormat, Object, macho};

use super::macho_sections::{function_record, static_record, target_rows};
use super::{object_bytes, options, static_raw};
use crate::{CodeRecord, SectionKind, generate};

fn relocated_init_static_record(triple: &str, section: &str) -> CodeRecord {
    let mut raw = static_raw(triple);
    raw.body.section = Some(section.to_owned());
    raw.body.allocations[0].bytes = vec![0; 8];
    raw.body.allocations[0].align = 8;
    raw.body.allocations[0].relocations = vec![Relocation {
        offset: 0,
        target: ConstantRelocTarget::Symbol(SymbolId(0)),
        addend: 0,
    }];
    raw.body.symbols = vec![Symbol {
        name: "init_fn".to_owned(),
        kind: BodySymbolKind::Function,
        weak: false,
    }];
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the relocated init static verifies");
    generate(body, abis, options()).expect("relocated Mach-O init static generation succeeds")
}

fn implied_static_rows() -> [(&'static str, &'static str, macho::SectionFlags); 6] {
    [
        (
            "__DATA",
            "__mod_init_func",
            macho::S_MOD_INIT_FUNC_POINTERS.into(),
        ),
        (
            "__DATA",
            "__mod_term_func",
            macho::S_MOD_TERM_FUNC_POINTERS.into(),
        ),
        ("__TEXT", "__cstring", macho::S_CSTRING_LITERALS.into()),
        ("__TEXT", "__literal4", macho::S_4BYTE_LITERALS.into()),
        ("__TEXT", "__literal8", macho::S_8BYTE_LITERALS.into()),
        ("__TEXT", "__literal16", macho::S_16BYTE_LITERALS.into()),
    ]
}

fn implied_symbol_kind(segment: &str) -> object::SymbolKind {
    if segment == "__TEXT" {
        object::SymbolKind::Unknown
    } else {
        object::SymbolKind::Data
    }
}

fn check_implied_target_row(triple: &str, architecture: object::Architecture) {
    for (segment, section_name, flags) in implied_static_rows() {
        let spec = format!("{segment},{section_name}");
        let record =
            static_record(triple, &spec).expect("name-implied Mach-O static lowers cleanly");
        check_custom_section_flags_and_placement(
            &record,
            architecture,
            segment,
            section_name,
            "_static",
            implied_symbol_kind(segment),
            flags,
        );
        let func =
            function_record(triple, &spec).expect("name-implied Mach-O function lowers cleanly");
        check_custom_section_flags_and_placement(
            &func,
            architecture,
            segment,
            section_name,
            "_caller",
            object::SymbolKind::Unknown,
            flags | macho::S_ATTR_SOME_INSTRUCTIONS,
        );
    }
    check_relocated_init_pointer_section(triple, architecture);
}

fn check_macho_name_implied_sections_preserve_target_types() {
    for (triple, architecture) in target_rows() {
        check_implied_target_row(triple, architecture);
    }
}

fn check_custom_section_flags_and_placement(
    record: &CodeRecord,
    architecture: object::Architecture,
    segment: &str,
    section_name: &str,
    symbol_name: &str,
    fallback_kind: object::SymbolKind,
    flags: macho::SectionFlags,
) {
    let bytes = object_bytes(record);
    let object = object::File::parse(bytes.as_slice()).expect("the implied-type object parses");
    assert_eq!(object.format(), BinaryFormat::MachO);
    assert_eq!(object.architecture(), architecture);
    let section = object
        .sections()
        .find(|section| {
            section.segment_name() == Ok(Some(segment)) && section.name() == Ok(section_name)
        })
        .expect("the implied-type Mach-O segment and section exist");
    assert_eq!(
        section.flags(),
        object::SectionFlags::MachO {
            flags,
            reserved2: 0,
        }
    );
    let symbol = object
        .symbols()
        .find(|symbol| symbol.name() == Ok(symbol_name))
        .expect("the implied-type object symbol exists");
    assert_eq!(symbol.section_index(), Some(section.index()));
    if fallback_kind != object::SymbolKind::Unknown {
        assert_eq!(symbol.kind(), fallback_kind);
    }
}

fn check_relocated_init_pointer_section(triple: &str, architecture: object::Architecture) {
    let record = relocated_init_static_record(triple, "__DATA,__mod_init_func");
    assert_eq!(record.sections()[0].kind, SectionKind::ReadOnlyDataWithRel);
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("relocated init object parses");
    assert_eq!(object.architecture(), architecture);
    let section = object
        .sections()
        .find(|section| {
            section.segment_name() == Ok(Some("__DATA")) && section.name() == Ok("__mod_init_func")
        })
        .expect("the relocated __DATA,__mod_init_func section exists");
    assert_eq!(
        section.flags(),
        object::SectionFlags::MachO {
            flags: macho::S_MOD_INIT_FUNC_POINTERS.into(),
            reserved2: 0,
        }
    );
    let targets: Vec<_> = section
        .relocations()
        .filter_map(|(_, reloc)| match reloc.target() {
            RelocationTarget::Symbol(idx) => object.symbol_by_index(idx).ok()?.name().ok(),
            _ => None,
        })
        .collect();
    assert_eq!(targets, ["_init_fn"]);
}

#[test]
fn macho_name_implied_sections_preserve_target_types() {
    check_macho_name_implied_sections_preserve_target_types();
}
