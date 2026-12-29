use instance::body::{Symbol, SymbolId, SymbolKind as BodySymbolKind};
use instance::constant::{RelocTarget as ConstantRelocTarget, Relocation};
use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _, RelocationTarget};
use object::{BinaryFormat, Object, macho};

use super::{object_bytes, options, raw, static_raw};
use crate::record::macho_section;
use crate::{CodeRecord, SectionKind, SectionRecord, generate};

const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_IOS: &str = "x86_64-apple-ios";
const AARCH64_IOS: &str = "aarch64-apple-ios";
const AARCH64_IOS_SIM: &str = "aarch64-apple-ios-sim";

fn target_rows() -> [(&'static str, object::Architecture); 5] {
    [
        (X86_64_MACOS, object::Architecture::X86_64),
        (AARCH64_MACOS, object::Architecture::Aarch64),
        (X86_64_IOS, object::Architecture::X86_64),
        (AARCH64_IOS, object::Architecture::Aarch64),
        (AARCH64_IOS_SIM, object::Architecture::Aarch64),
    ]
}

fn function_record(
    triple: &str,
    section: &str,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut raw = raw(triple, true);
    raw.body.section = Some(section.to_owned());
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the custom-section function verifies");
    generate(body, abis, options())
}

fn static_record(
    triple: &str,
    section: &str,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut raw = static_raw(triple);
    raw.body.section = Some(section.to_owned());
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the custom-section static verifies");
    generate(body, abis, options())
}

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

fn zero_static_record(triple: &str, section: &str) -> CodeRecord {
    let mut raw = static_raw(triple);
    raw.body.section = Some(section.to_owned());
    raw.body.allocations[0].bytes = vec![0; 4];
    raw.body.allocations[0].mutable = true;
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the custom zero static verifies");
    generate(body, abis, options()).expect("custom Mach-O zero static generation succeeds")
}

fn check_custom_section(
    record: &CodeRecord,
    architecture: object::Architecture,
    (segment, section_name): (&str, &str),
    (symbol_name, kind): (&str, object::SymbolKind),
    flags: macho::SectionFlags,
) {
    let bytes = object_bytes(record);
    let object = object::File::parse(bytes.as_slice()).expect("the custom-section object parses");
    assert_eq!(object.format(), BinaryFormat::MachO);
    assert_eq!(object.architecture(), architecture);
    let section = object
        .sections()
        .find(|sec| sec.segment_name() == Ok(Some(segment)) && sec.name() == Ok(section_name))
        .expect("the custom Mach-O segment and section exist");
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
        .expect("the custom-section object symbol exists");
    assert_eq!(symbol.section_index(), Some(section.index()));
    if kind != object::SymbolKind::Unknown {
        assert_eq!(symbol.kind(), kind);
    }
}

fn check_regular_target_row(triple: &str, architecture: object::Architecture) {
    let text_sym = ("_caller", object::SymbolKind::Text);
    let data_sym = ("_static", object::SymbolKind::Data);
    let function = function_record(triple, "__TEXT,__crab_text").expect("custom function");
    let custom_text_flags = macho::S_REGULAR | macho::S_ATTR_SOME_INSTRUCTIONS;
    check_custom_section(
        &function,
        architecture,
        ("__TEXT", "__crab_text"),
        text_sym,
        custom_text_flags,
    );
    let standard = function_record(triple, "__TEXT,__text").expect("standard function");
    let std_text_flags = custom_text_flags | macho::S_ATTR_PURE_INSTRUCTIONS;
    check_custom_section(
        &standard,
        architecture,
        ("__TEXT", "__text"),
        text_sym,
        std_text_flags,
    );
    for spec in ["__DATA,__crab_data", " \t__DATA\n,\r\x0b\x0c__crab_data "] {
        let data = static_record(triple, spec).expect("custom static");
        assert_eq!(data.sections()[0].name, "__DATA,__crab_data");
        check_custom_section(
            &data,
            architecture,
            ("__DATA", "__crab_data"),
            data_sym,
            macho::S_REGULAR.into(),
        );
    }
    let max_padded =
        static_record(triple, " __12345678901234 , __12345678901234 ").expect("16-byte fields");
    check_custom_section(
        &max_padded,
        architecture,
        ("__12345678901234", "__12345678901234"),
        data_sym,
        macho::S_REGULAR.into(),
    );
    let zero_static = zero_static_record(triple, "__DATA,__crab_zero");
    assert_eq!(zero_static.sections()[0].kind, SectionKind::Data);
    check_custom_section(
        &zero_static,
        architecture,
        ("__DATA", "__crab_zero"),
        data_sym,
        macho::S_REGULAR.into(),
    );
    let standard_data = static_record(triple, "__TEXT,__text").expect("standard data");
    check_custom_section(
        &standard_data,
        architecture,
        ("__TEXT", "__text"),
        ("_static", object::SymbolKind::Text),
        macho::S_REGULAR | macho::S_ATTR_PURE_INSTRUCTIONS,
    );
}

fn check_macho_custom_sections_match_target_oracles() {
    for (triple, architecture) in target_rows() {
        check_regular_target_row(triple, architecture);
    }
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
        let names = (segment, section_name);
        let static_sym = ("_static", implied_symbol_kind(segment));
        for spec in [
            format!("{segment},{section_name}"),
            format!(" {segment}\t,\n{section_name} "),
        ] {
            let record = static_record(triple, &spec).expect("name-implied static");
            assert_eq!(
                record.sections()[0].name,
                format!("{segment},{section_name}")
            );
            check_custom_section(&record, architecture, names, static_sym, flags);
        }
        let func =
            function_record(triple, &format!("{segment},{section_name}")).expect("name-implied fn");
        let fn_sym = ("_caller", object::SymbolKind::Unknown);
        check_custom_section(
            &func,
            architecture,
            names,
            fn_sym,
            flags | macho::S_ATTR_SOME_INSTRUCTIONS,
        );
    }
    check_relocated_init_pointer_section(triple, architecture);
}

fn check_macho_name_implied_sections_preserve_target_types() {
    assert_eq!(
        macho_section::parse("__DATA,__mod_init_func ").map(|name| (name.segment, name.section)),
        Some(("__DATA", "__mod_init_func"))
    );
    assert_eq!(
        macho_section::parse(" \t__TEXT\n,\r\x0b\x0c__cstring ")
            .map(|name| (name.segment, name.section)),
        Some(("__TEXT", "__cstring"))
    );
    for (triple, architecture) in target_rows() {
        check_implied_target_row(triple, architecture);
    }
    let clean = static_record(AARCH64_MACOS, "__DATA,__mod_init_func").expect("clean init static");
    let padded =
        static_record(AARCH64_MACOS, "__DATA, __mod_init_func ").expect("padded init static");
    let merged = CodeRecord::merge(&[clean, padded]).expect("normalized sections merge cleanly");
    assert_eq!(merged.sections().len(), 1);
}

fn check_relocated_init_pointer_section(triple: &str, architecture: object::Architecture) {
    let record = relocated_init_static_record(triple, "__DATA,__mod_init_func ");
    assert_eq!(record.sections()[0].kind, SectionKind::ReadOnlyDataWithRel);
    assert_eq!(record.sections()[0].name, "__DATA,__mod_init_func");
    check_custom_section(
        &record,
        architecture,
        ("__DATA", "__mod_init_func"),
        ("_static", object::SymbolKind::Data),
        macho::S_MOD_INIT_FUNC_POINTERS.into(),
    );
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("relocated init object parses");
    let section = object
        .sections()
        .find(|sec| sec.name() == Ok("__mod_init_func"))
        .expect("the relocated __DATA,__mod_init_func section exists");
    let targets: Vec<_> = section
        .relocations()
        .filter_map(|(_, reloc)| match reloc.target() {
            RelocationTarget::Symbol(idx) => object.symbol_by_index(idx).ok()?.name().ok(),
            _ => None,
        })
        .collect();
    assert_eq!(targets, ["_init_fn"]);
}

fn uninit_section_record(name: &str) -> SectionRecord {
    SectionRecord {
        name: name.to_owned(),
        kind: SectionKind::UninitializedData,
        align: 8,
        bytes: vec![0; 8],
    }
}

fn check_custom_zero_fill_record_keeps_its_zero_fill_type() {
    let format = zero_static_record(AARCH64_MACOS, "__DATA,__crab_zero").object_format();
    let record = CodeRecord::new(
        format,
        vec![uninit_section_record(" __DATA , __crab_zero ")],
        Vec::new(),
        Vec::new(),
    );
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the zero-fill object parses");
    let section = object
        .sections()
        .find(|sec| sec.segment_name() == Ok(Some("__DATA")) && sec.name() == Ok("__crab_zero"))
        .expect("the custom zero-fill section exists");
    assert_eq!(
        section.flags(),
        object::SectionFlags::MachO {
            flags: macho::S_ZEROFILL.into(),
            reserved2: 0,
        }
    );
    for bad in [
        "__TEXT,__cstring",
        "__DATA,__mod_init_func ",
        "__DATA,__bss",
    ] {
        let rec = CodeRecord::new(
            format,
            vec![uninit_section_record(bad)],
            Vec::new(),
            Vec::new(),
        );
        assert!(rec.emit().is_err(), "conflicting zero-fill section {bad:?}");
    }
}

fn check_macho_custom_section_boundaries_are_typed_refusals() {
    for section in [
        ".text.custom",
        "__TEXT",
        "__TEXT,",
        ",__text",
        "__TEXT, ",
        " ,__text",
        "__TEXT,__text,",
        "__TEXT,__text, ",
        "__TEXT,__text,extra",
        "__123456789012345,__text",
        "__TEXT,__123456789012345",
        "__TEXT,__te\0xt",
        "__TEXT,__eh_frame",
        " __TEXT , __eh_frame ",
        "__DATA,__bss",
        " __DATA , __bss ",
        "__DATA,__common",
        "__DATA,__la_symbol_ptr",
        "__DATA,__nl_symbol_ptr",
        "__DATA,__thread_data",
        "__DATA,__thread_bss",
        "__DATA,__thread_vars",
        "__DATA,__thread_init",
        "__DATA,__thread_ptr",
        "__LD,__compact_unwind",
        "__LLVM,__remarks",
        "__DWARF,__debug_info",
        "__DWARF,__debug_line",
        " __DWARF , __crab_debug ",
    ] {
        assert!(
            function_record(AARCH64_MACOS, section).is_err(),
            "{section:?}"
        );
        assert!(
            static_record(AARCH64_MACOS, section).is_err(),
            "{section:?}"
        );
    }
}

#[test]
fn macho_custom_sections_match_target_oracles() {
    check_macho_custom_sections_match_target_oracles();
}

#[test]
fn macho_name_implied_sections_preserve_target_types() {
    check_macho_name_implied_sections_preserve_target_types();
}

#[test]
fn custom_zero_fill_records_keep_their_zero_fill_type() {
    check_custom_zero_fill_record_keeps_its_zero_fill_type();
}

#[test]
fn macho_custom_section_boundaries_are_typed_refusals() {
    check_macho_custom_section_boundaries_are_typed_refusals();
}
