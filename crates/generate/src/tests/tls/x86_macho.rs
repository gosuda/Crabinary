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
    assert_eq!(relocation.addend(), 0);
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
    assert!(
        tail.windows(4)
            .any(|window| window == [0x48, 0x83, 0xc0, 0x03]),
        "the TLS constant addend is not added after the TLS address: {text:02x?}"
    );
}

#[test]
fn x86_macho_tls_pointer_constant_adds_after_tls_address() {
    check_x86_macho_tls_pointer_constant_adds_after_tls_address();
}

fn check_x86_macho_tls_static_uses_thread_data_and_thread_vars() {
    let record =
        tls_static_record(X86_64_MACOS).expect("x86-64 Mach-O TLS static generation succeeds");
    assert_eq!(record.sections()[0].bytes, [1, 2, 3, 4]);

    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS static object parses");
    let thread_data = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Tls)
        .expect("the object has a TLS data section");
    assert_eq!(thread_data.segment_name(), Ok(Some("__DATA")));
    assert_eq!(thread_data.name(), Ok("__thread_data"));
    assert_eq!(
        thread_data.data().expect("the TLS data section has data"),
        [1, 2, 3, 4]
    );
    let thread_vars = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::TlsVariables)
        .expect("the object has a TLS variables section");
    assert_eq!(thread_vars.segment_name(), Ok(Some("__DATA")));
    assert_eq!(thread_vars.name(), Ok("__thread_vars"));
    assert_eq!(
        thread_vars
            .data()
            .expect("the TLS variables section has data")
            .len(),
        24
    );

    let tlv = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("_static"))
        .expect("the TLS variable symbol exists");
    assert_eq!(tlv.kind(), object::SymbolKind::Tls);
    assert_eq!(tlv.section_index(), Some(thread_vars.index()));
    assert_eq!(tlv.size(), 24);
    let init = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("_static$tlv$init"))
        .expect("the TLS initializer symbol exists");
    assert_eq!(init.kind(), object::SymbolKind::Tls);
    assert!(init.is_local());
    assert_eq!(init.section_index(), Some(thread_data.index()));
    assert_eq!(init.size(), 4);

    let relocations = thread_vars.relocations().collect::<Vec<_>>();
    assert_eq!(relocations.len(), 2);
    let flags = RelocationFlags::MachO {
        r_type: macho::X86_64_RELOC_UNSIGNED,
        r_pcrel: false,
        r_length: 3,
    };
    assert_eq!(relocations[0].0, 0);
    assert_eq!(relocations[0].1.flags(), flags);
    assert_eq!(
        relocation_symbol_name(&object, &relocations[0].1),
        "__tlv_bootstrap"
    );
    assert_eq!(relocations[1].0, 16);
    assert_eq!(relocations[1].1.flags(), flags);
    assert_eq!(
        relocation_symbol_name(&object, &relocations[1].1),
        "_static$tlv$init"
    );
}

#[test]
fn x86_macho_tls_static_uses_thread_data_and_thread_vars() {
    check_x86_macho_tls_static_uses_thread_data_and_thread_vars();
}

fn check_x86_macho_tls_shape_boundaries_are_typed_refusals() {
    expect_tls_refusal(
        tls_function_record(X86_64_MACOS, SymbolKind::Data, false),
        "a non-TLS symbol in an x86-64 Mach-O TLS address",
    );
    let mut custom = tls_static_raw(X86_64_MACOS);
    custom.body.section = Some(".custom".to_owned());
    expect_tls_refusal(generate_raw(custom), "a custom-section x86-64 Mach-O TLS static");
}

#[test]
fn x86_macho_tls_shape_boundaries_are_typed_refusals() {
    check_x86_macho_tls_shape_boundaries_are_typed_refusals();
}
