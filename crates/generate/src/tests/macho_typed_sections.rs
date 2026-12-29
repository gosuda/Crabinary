use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _};
use object::{BinaryFormat, Object, macho};

use super::{object_bytes, options, raw, static_raw};
use crate::{CodeRecord, generate};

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
    let (body, abis) = verify(raw, &pin).expect("the typed-section function verifies");
    generate(body, abis, options())
}

fn static_record(
    triple: &str,
    section: &str,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut raw = static_raw(triple);
    raw.body.section = Some(section.to_owned());
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the typed-section static verifies");
    generate(body, abis, options())
}

fn check_section(
    record: &CodeRecord,
    architecture: object::Architecture,
    segment: &str,
    section_name: &str,
    symbol_name: &str,
    kind: object::SymbolKind,
    flags: macho::SectionFlags,
) {
    let bytes = object_bytes(record);
    let object = object::File::parse(bytes.as_slice()).expect("the typed-section object parses");
    assert_eq!(object.format(), BinaryFormat::MachO);
    assert_eq!(object.architecture(), architecture);
    let section = object
        .sections()
        .find(|section| {
            section.segment_name() == Ok(Some(segment)) && section.name() == Ok(section_name)
        })
        .expect("the typed Mach-O segment and section exist");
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
        .expect("the typed-section object symbol exists");
    assert_eq!(symbol.kind(), kind);
    assert_eq!(symbol.section_index(), Some(section.index()));
}

fn check_macho_explicit_typed_sections_match_target_oracles() {
    for (triple, architecture) in target_rows() {
        let function = function_record(triple, "__TEXT,__crab_typed,regular")
            .expect("explicit regular custom Mach-O function generation succeeds");
        check_section(
            &function,
            architecture,
            "__TEXT",
            "__crab_typed",
            "_caller",
            object::SymbolKind::Text,
            macho::S_ATTR_SOME_INSTRUCTIONS,
        );
        let literals = static_record(triple, "__TEXT,__crab_literals,cstring_literals")
            .expect("explicit cstring custom Mach-O static generation succeeds");
        check_section(
            &literals,
            architecture,
            "__TEXT",
            "__crab_literals",
            "_static",
            object::SymbolKind::Data,
            macho::S_CSTRING_LITERALS.into(),
        );
        let constructor = static_record(triple, "__DATA,__mod_init_func,mod_init_funcs")
            .expect("exactly typed canonical constructor Mach-O static generation succeeds");
        check_section(
            &constructor,
            architecture,
            "__DATA",
            "__mod_init_func",
            "_static",
            object::SymbolKind::Data,
            macho::S_MOD_INIT_FUNC_POINTERS.into(),
        );
        let attributed = static_record(
            triple,
            "__TEXT,__crab_keep,regular,no_dead_strip+live_support",
        )
        .expect("explicit attributed custom Mach-O static generation succeeds");
        check_section(
            &attributed,
            architecture,
            "__TEXT",
            "__crab_keep",
            "_static",
            object::SymbolKind::Data,
            macho::S_ATTR_NO_DEAD_STRIP | macho::S_ATTR_LIVE_SUPPORT,
        );
        let text = function_record(triple, "__TEXT,__text,regular,pure_instructions")
            .expect("exactly typed canonical text Mach-O function generation succeeds");
        check_section(
            &text,
            architecture,
            "__TEXT",
            "__text",
            "_caller",
            object::SymbolKind::Text,
            macho::S_ATTR_PURE_INSTRUCTIONS | macho::S_ATTR_SOME_INSTRUCTIONS,
        );
        let eh_frame = static_record(
            triple,
            "__TEXT,__eh_frame,coalesced,no_toc+strip_static_syms+live_support",
        )
        .expect("exactly typed canonical eh-frame Mach-O static generation succeeds");
        check_section(
            &eh_frame,
            architecture,
            "__TEXT",
            "__eh_frame",
            "_static",
            object::SymbolKind::Data,
            macho::S_COALESCED
                | macho::S_ATTR_NO_TOC
                | macho::S_ATTR_STRIP_STATIC_SYMS
                | macho::S_ATTR_LIVE_SUPPORT,
        );
    }
}

fn check_exactly_typed_debug_and_tls_names_match_target_oracles() {
    for (triple, architecture) in target_rows() {
        let tls = static_record(triple, "__DATA,__thread_data,thread_local_regular")
            .expect("exactly typed canonical TLS-data Mach-O static generation succeeds");
        check_section(
            &tls,
            architecture,
            "__DATA",
            "__thread_data",
            "_static",
            object::SymbolKind::Tls,
            macho::S_THREAD_LOCAL_REGULAR.into(),
        );
        let debug = static_record(triple, "__DWARF,__debug_line,regular,debug")
            .expect("exactly typed canonical debug Mach-O static generation succeeds");
        check_section(
            &debug,
            architecture,
            "__DWARF",
            "__debug_line",
            "_static",
            object::SymbolKind::Unknown,
            macho::S_ATTR_DEBUG,
        );
    }
}

fn check_macho_explicit_typed_section_boundaries_are_typed_refusals() {
    for section in [
        "__TEXT,__crab_unknown,unknown",
        "__TEXT,__crab_bad_attr,regular,bad_attribute",
        "__TEXT,__crab_system_attr,regular,some_instructions",
        "__TEXT,__crab_lazy,lazy_symbol_pointers",
        "__TEXT,__crab_nonlazy,non_lazy_symbol_pointers",
        "__TEXT,__crab_tlv_ptr,thread_local_variable_pointers",
        "__DATA,__crab_zero,thread_local_zerofill",
        "__DATA,__thread_bss,thread_local_zerofill",
        "__TEXT,__crab_stubs,symbol_stubs,none,5",
        "__TEXT,__crab_extra,regular,none,0,extra",
        "__DATA,__mod_init_func,regular",
        "__TEXT,__text,regular",
        "__TEXT,__eh_frame,coalesced",
        "__DATA,__bss,regular",
        "__DATA,__common,regular",
        "__TEXT,__crab_empty_type,",
        "__TEXT,__crab_empty_attr,regular,",
    ] {
        assert!(
            function_record(AARCH64_MACOS, section).is_err(),
            "unsupported explicit Mach-O function section {section:?}"
        );
        assert!(
            static_record(AARCH64_MACOS, section).is_err(),
            "unsupported explicit Mach-O static section {section:?}"
        );
    }
}

fn check_canonical_typed_names_merge_with_two_part_names() {
    for (untyped, typed) in [
        ("__DATA,__crab_data", "__DATA,__crab_data,regular"),
        ("__DATA,__crab_data", "__DATA,__crab_data,regular,none"),
        (
            "__DATA,__mod_init_func",
            "__DATA,__mod_init_func,mod_init_funcs",
        ),
        ("__TEXT,__text", "__TEXT,__text,regular,pure_instructions"),
    ] {
        let first = static_record(AARCH64_MACOS, untyped).expect("canonical two-part static");
        let second = static_record(AARCH64_MACOS, typed).expect("canonical typed static");
        let merged = CodeRecord::merge(&[first, second]).expect("canonical sections merge");
        assert_eq!(merged.sections().len(), 1, "{untyped:?} with {typed:?}");
    }
}

fn check_equivalent_attribute_spellings_merge() {
    let first = static_record(
        AARCH64_MACOS,
        " \t__TEXT\n,\r\x0b\x0c__crab_keep , regular , live_support + no_dead_strip ",
    )
    .expect("padded attributed static");
    let second = static_record(
        AARCH64_MACOS,
        "__TEXT,__crab_keep,regular,no_dead_strip+live_support",
    )
    .expect("canonically ordered attributed static");
    let merged = CodeRecord::merge(&[first, second]).expect("equivalent attributes merge");
    assert_eq!(merged.sections().len(), 1);
}

#[test]
fn macho_explicit_typed_sections_match_target_oracles() {
    check_macho_explicit_typed_sections_match_target_oracles();
}

#[test]
fn exactly_typed_debug_and_tls_names_match_target_oracles() {
    check_exactly_typed_debug_and_tls_names_match_target_oracles();
}

#[test]
fn macho_explicit_typed_section_boundaries_are_typed_refusals() {
    check_macho_explicit_typed_section_boundaries_are_typed_refusals();
}

#[test]
fn canonical_typed_names_merge_with_two_part_names() {
    check_canonical_typed_names_merge_with_two_part_names();
}

#[test]
fn equivalent_attribute_spellings_merge() {
    check_equivalent_attribute_spellings_merge();
}
