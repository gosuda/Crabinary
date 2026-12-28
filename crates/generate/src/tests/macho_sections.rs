use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _};
use object::{BinaryFormat, Object, macho};

use super::{object_bytes, options, raw, static_raw};
use crate::{CodeRecord, SectionKind, SectionRecord, generate};

const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_IOS: &str = "x86_64-apple-ios";
const AARCH64_IOS: &str = "aarch64-apple-ios";
const AARCH64_IOS_SIM: &str = "aarch64-apple-ios-sim";

pub(super) fn target_rows() -> [(&'static str, object::Architecture); 5] {
    [
        (X86_64_MACOS, object::Architecture::X86_64),
        (AARCH64_MACOS, object::Architecture::Aarch64),
        (X86_64_IOS, object::Architecture::X86_64),
        (AARCH64_IOS, object::Architecture::Aarch64),
        (AARCH64_IOS_SIM, object::Architecture::Aarch64),
    ]
}

pub(super) fn function_record(
    triple: &str,
    section: &str,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut raw = raw(triple, true);
    raw.body.section = Some(section.to_owned());
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the custom-section function verifies");
    generate(body, abis, options())
}

pub(super) fn static_record(
    triple: &str,
    section: &str,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut raw = static_raw(triple);
    raw.body.section = Some(section.to_owned());
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the custom-section static verifies");
    generate(body, abis, options())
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
    segment: &str,
    section_name: &str,
    symbol_name: &str,
    kind: object::SymbolKind,
    flags: macho::SectionFlags,
) {
    let bytes = object_bytes(record);
    let object = object::File::parse(bytes.as_slice()).expect("the custom-section object parses");
    assert_eq!(object.format(), BinaryFormat::MachO);
    assert_eq!(object.architecture(), architecture);
    let section = object
        .sections()
        .find(|section| {
            section.segment_name() == Ok(Some(segment)) && section.name() == Ok(section_name)
        })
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
    assert_eq!(symbol.kind(), kind);
    assert_eq!(symbol.section_index(), Some(section.index()));
}

fn check_macho_custom_sections_match_target_oracles() {
    for (triple, architecture) in target_rows() {
        let function = function_record(triple, "__TEXT,__crab_text")
            .expect("custom Mach-O function generation succeeds");
        check_custom_section(
            &function,
            architecture,
            "__TEXT",
            "__crab_text",
            "_caller",
            object::SymbolKind::Text,
            macho::S_REGULAR | macho::S_ATTR_SOME_INSTRUCTIONS,
        );
        let standard = function_record(triple, "__TEXT,__text")
            .expect("standard-named custom Mach-O function generation succeeds");
        check_custom_section(
            &standard,
            architecture,
            "__TEXT",
            "__text",
            "_caller",
            object::SymbolKind::Text,
            macho::S_REGULAR | macho::S_ATTR_PURE_INSTRUCTIONS | macho::S_ATTR_SOME_INSTRUCTIONS,
        );
        let static_object = static_record(triple, "__DATA,__crab_data")
            .expect("custom Mach-O static generation succeeds");
        check_custom_section(
            &static_object,
            architecture,
            "__DATA",
            "__crab_data",
            "_static",
            object::SymbolKind::Data,
            macho::S_REGULAR.into(),
        );
        let whitespace = static_record(triple, "__DATA, __crab_space")
            .expect("whitespace-padded custom Mach-O static generation succeeds");
        check_custom_section(
            &whitespace,
            architecture,
            "__DATA",
            "__crab_space",
            "_static",
            object::SymbolKind::Data,
            macho::S_REGULAR.into(),
        );
        let zero_static = zero_static_record(triple, "__DATA,__crab_zero");
        assert_eq!(zero_static.sections()[0].kind, SectionKind::Data);
        check_custom_section(
            &zero_static,
            architecture,
            "__DATA",
            "__crab_zero",
            "_static",
            object::SymbolKind::Data,
            macho::S_REGULAR.into(),
        );
        let standard_data = static_record(triple, "__TEXT,__text")
            .expect("standard-named custom Mach-O data generation succeeds");
        check_custom_section(
            &standard_data,
            architecture,
            "__TEXT",
            "__text",
            "_static",
            object::SymbolKind::Text,
            macho::S_REGULAR | macho::S_ATTR_PURE_INSTRUCTIONS,
        );
    }
}

fn check_custom_zero_fill_record_keeps_its_zero_fill_type() {
    let format = zero_static_record(AARCH64_MACOS, "__DATA,__crab_zero").object_format();
    let section = SectionRecord {
        name: "__DATA,__crab_zero".to_owned(),
        kind: SectionKind::UninitializedData,
        align: 8,
        bytes: vec![0; 8],
    };
    let record = CodeRecord::new(format, vec![section], Vec::new(), Vec::new());
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the zero-fill object parses");
    let section = object
        .sections()
        .find(|section| section.name() == Ok("__crab_zero"))
        .expect("the custom zero-fill section exists");
    assert_eq!(
        section.flags(),
        object::SectionFlags::MachO {
            flags: macho::S_ZEROFILL.into(),
            reserved2: 0,
        }
    );
    for conflicting in ["__TEXT,__cstring", "__DATA,__mod_init_func", "__DATA,__bss"] {
        let bad = SectionRecord {
            name: conflicting.to_owned(),
            kind: SectionKind::UninitializedData,
            align: 8,
            bytes: vec![0; 8],
        };
        assert!(
            CodeRecord::new(format, vec![bad], Vec::new(), Vec::new())
                .emit()
                .is_err(),
            "conflicting zero-fill custom Mach-O section {conflicting:?}"
        );
    }
}

fn check_macho_custom_section_boundaries_are_typed_refusals() {
    for section in [
        ".text.custom",
        "__TEXT",
        "__TEXT,",
        ",__text",
        "__TEXT,__text,extra",
        "__123456789012345,__text",
        "__TEXT,__123456789012345",
        "__TEXT,__te\0xt",
        "__TEXT,__eh_frame",
        "__DATA,__bss",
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
        "__DWARF,__crab_debug",
    ] {
        assert!(
            function_record(AARCH64_MACOS, section).is_err(),
            "refused Mach-O custom function section {section:?}"
        );
        assert!(
            static_record(AARCH64_MACOS, section).is_err(),
            "refused Mach-O custom static section {section:?}"
        );
    }
}

#[test]
fn macho_custom_sections_match_target_oracles() {
    check_macho_custom_sections_match_target_oracles();
}

#[test]
fn custom_zero_fill_records_keep_their_zero_fill_type() {
    check_custom_zero_fill_record_keeps_its_zero_fill_type();
}

#[test]
fn macho_custom_section_boundaries_are_typed_refusals() {
    check_macho_custom_section_boundaries_are_typed_refusals();
}
