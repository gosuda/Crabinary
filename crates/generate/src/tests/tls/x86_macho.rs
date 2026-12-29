use object::read::RelocationTarget;
use object::{Object, macho};

use super::*;

const TLV_SEQUENCE: [u8; 9] = [0x48, 0x8b, 0x3d, 0, 0, 0, 0, 0xff, 0x17];

fn tlv_sequence_offset(text: &[u8]) -> Option<usize> {
    text.windows(TLV_SEQUENCE.len())
        .position(|window| window == TLV_SEQUENCE)
}

fn relocation_symbol_name<'a>(
    object: &object::File<'a>,
    relocation: &object::read::Relocation,
) -> &'a str {
    let RelocationTarget::Symbol(index) = relocation.target() else {
        panic!("the Mach-O TLS relocation targets a symbol")
    };
    object
        .symbol_by_index(index)
        .expect("the relocation target symbol parses")
        .name()
        .expect("the relocation target symbol has a name")
}

fn check_x86_macho_tls_address_matches_tlv_oracle() {
    let record = tls_function_record(X86_64_MACOS, SymbolKind::ThreadLocal, false)
        .expect("x86-64 Mach-O TLS address generation succeeds");
    let text = &record.sections()[0].bytes;
    let sequence = tlv_sequence_offset(text).expect("the text has the Mach-O TLV oracle");
    let names = relocation_names(&record);
    assert_eq!(names, [("tls_variable".to_owned(), -4)]);

    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS object parses");
    let object_text = text_bytes(&bytes);
    let object_sequence =
        tlv_sequence_offset(&object_text).expect("the object text has the Mach-O TLV oracle");
    assert_eq!(object_sequence, sequence);
    let text_section = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Text)
        .expect("the object has a text section");
    let relocations = text_section.relocations().collect::<Vec<_>>();
    assert_eq!(relocations.len(), 1);
    let (offset, relocation) = &relocations[0];
    assert_eq!(*offset, object_sequence as u64 + 3);
    assert_eq!(
        relocation.flags(),
        RelocationFlags::MachO {
            r_type: macho::X86_64_RELOC_TLV,
            r_pcrel: true,
            r_length: 2,
        }
    );
    assert_eq!(relocation.addend(), -4);
    assert_eq!(relocation_symbol_name(&object, relocation), "_tls_variable");
}

#[test]
fn x86_macho_tls_address_matches_tlv_oracle() {
    check_x86_macho_tls_address_matches_tlv_oracle();
}

fn check_x86_macho_tls_pointer_constant_adds_after_tls_address() {
    let record = tls_function_record(X86_64_MACOS, SymbolKind::ThreadLocal, true)
        .expect("x86-64 Mach-O TLS pointer constant generation succeeds");
    let text = &record.sections()[0].bytes;
    let sequence = tlv_sequence_offset(text).expect("the text has the Mach-O TLV oracle");
    let tail = &text[sequence + TLV_SEQUENCE.len()..];
    let imm8_add = [0x48, 0x83, 0xc0, 0x03];
    let imm32_add = [0x48, 0x81, 0xc0, 0x03, 0, 0, 0];
    assert!(
        tail.starts_with(&imm8_add) || tail.starts_with(&imm32_add),
        "the TLS constant addend is not added after the TLS address: {text:02x?}"
    );
}

#[test]
fn x86_macho_tls_pointer_constant_adds_after_tls_address() {
    check_x86_macho_tls_pointer_constant_adds_after_tls_address();
}

fn section_evidence(
    object: &object::File<'_>,
    kind: object::SectionKind,
    segment: &str,
    name: &str,
) -> (object::read::SectionIndex, u64) {
    let section = object
        .sections()
        .find(|section| section.kind() == kind)
        .expect("the Mach-O TLS section exists");
    assert_eq!(section.segment_name(), Ok(Some(segment)));
    assert_eq!(section.name(), Ok(name));
    (section.index(), section.address())
}

fn thread_data_evidence(object: &object::File<'_>) -> (object::read::SectionIndex, u64) {
    let evidence = section_evidence(object, object::SectionKind::Tls, "__DATA", "__thread_data");
    let section = object
        .section_by_index(evidence.0)
        .expect("the TLS data section parses");
    assert_eq!(
        section.data().expect("the TLS data section has data"),
        [1, 2, 3, 4]
    );
    evidence
}

fn thread_vars_evidence(object: &object::File<'_>) -> (object::read::SectionIndex, u64) {
    let evidence = section_evidence(
        object,
        object::SectionKind::TlsVariables,
        "__DATA",
        "__thread_vars",
    );
    let section = object
        .section_by_index(evidence.0)
        .expect("the TLS variables section parses");
    assert_eq!(section.size(), 24);
    assert_eq!(
        section.data().expect("the TLS variables section has data"),
        [0; 24]
    );
    evidence
}

fn thread_vars_relocations(object: &object::File<'_>, index: object::read::SectionIndex) {
    let section = object
        .section_by_index(index)
        .expect("the TLS variables section parses");
    let relocations = section.relocations().collect::<Vec<_>>();
    assert_eq!(relocations.len(), 2);
    let flags = RelocationFlags::MachO {
        r_type: macho::X86_64_RELOC_UNSIGNED,
        r_pcrel: false,
        r_length: 3,
    };
    for (offset, name) in [(0, "__tlv_bootstrap"), (16, "_static$tlv$init")] {
        let (_, relocation) = relocations
            .iter()
            .find(|(actual, _)| *actual == offset)
            .expect("the TLS variables relocation exists");
        assert_eq!(relocation.flags(), flags);
        assert_eq!(relocation.addend(), 0);
        assert_eq!(relocation_symbol_name(object, relocation), name);
    }
}

fn check_x86_macho_tls_static_uses_thread_data_and_thread_vars() {
    let record =
        tls_static_record(X86_64_MACOS).expect("x86-64 Mach-O TLS static generation succeeds");
    assert_eq!(record.sections()[0].bytes, [1, 2, 3, 4]);

    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS static object parses");
    let thread_data = thread_data_evidence(&object);
    let thread_vars = thread_vars_evidence(&object);

    let tlv = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("_static"))
        .expect("the TLS variable symbol exists");
    assert_eq!(tlv.kind(), object::SymbolKind::Tls);
    assert_eq!(tlv.section_index(), Some(thread_vars.0));
    assert_eq!(tlv.address(), thread_vars.1);
    let init = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("_static$tlv$init"))
        .expect("the TLS initializer symbol exists");
    assert_eq!(init.kind(), object::SymbolKind::Tls);
    assert!(init.is_local());
    assert_eq!(init.section_index(), Some(thread_data.0));
    assert_eq!(init.address(), thread_data.1);
    thread_vars_relocations(&object, thread_vars.0);
}
#[test]
fn x86_macho_tls_static_uses_thread_data_and_thread_vars() {
    check_x86_macho_tls_static_uses_thread_data_and_thread_vars();
}

fn check_x86_macho_empty_tls_static_has_a_nonempty_macho_subsection() {
    let mut raw = tls_static_raw(X86_64_MACOS);
    raw.body.allocations[0].bytes.clear();
    let record = generate_raw(raw).expect("empty x86-64 Mach-O TLS static generation succeeds");
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS static object parses");
    let thread_data = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Tls)
        .expect("the object has a TLS data section");
    assert_eq!(thread_data.size(), 1);
    assert_eq!(
        thread_data.data().expect("the TLS data section has data"),
        [0]
    );
}

#[test]
fn x86_macho_empty_tls_static_has_a_nonempty_macho_subsection() {
    check_x86_macho_empty_tls_static_has_a_nonempty_macho_subsection();
}

fn check_x86_macho_tls_shape_boundaries_are_typed_refusals() {
    expect_tls_refusal(
        tls_function_record(X86_64_MACOS, SymbolKind::Data, false),
        "a non-TLS symbol in an x86-64 Mach-O TLS address",
    );
    let mut custom = tls_static_raw(X86_64_MACOS);
    custom.body.section = Some(".custom".to_owned());
    expect_tls_refusal(
        generate_raw(custom),
        "a custom-section x86-64 Mach-O TLS static",
    );
}

#[test]
fn x86_macho_tls_shape_boundaries_are_typed_refusals() {
    check_x86_macho_tls_shape_boundaries_are_typed_refusals();
}
