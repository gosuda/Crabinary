use object::{Object, macho};

use super::macho_evidence::{relocation_symbol_name, thread_data_evidence, thread_vars_evidence};
use super::*;

const TLV_SEQUENCE: [u8; 16] = [
    0x00, 0x00, 0x00, 0x90, 0x00, 0x00, 0x40, 0xf9, 0x01, 0x00, 0x40, 0xf9, 0x20, 0x00, 0x3f, 0xd6,
];

fn tlv_sequence_offset(text: &[u8]) -> Option<usize> {
    text.windows(TLV_SEQUENCE.len())
        .position(|window| window == TLV_SEQUENCE)
}

fn check_aarch64_macho_tls_address_matches_tlv_oracle() {
    let record = tls_function_record(AARCH64_MACOS, SymbolKind::ThreadLocal, false)
        .expect("AArch64 Mach-O TLS address generation succeeds");
    let text = &record.sections()[0].bytes;
    let sequence = tlv_sequence_offset(text).expect("the text has the Mach-O TLV oracle");
    let names = relocation_names(&record);
    assert_eq!(
        names,
        [
            ("tls_variable".to_owned(), 0),
            ("tls_variable".to_owned(), 0)
        ]
    );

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
    assert_eq!(relocations.len(), 2);
    let (_, relocation) = relocations
        .iter()
        .find(|(offset, _)| *offset == object_sequence as u64)
        .expect("the TLVP page relocation exists");
    assert_eq!(
        relocation.flags(),
        RelocationFlags::MachO {
            r_type: macho::ARM64_RELOC_TLVP_LOAD_PAGE21,
            r_pcrel: true,
            r_length: 2,
        }
    );
    assert_eq!(relocation.addend(), 0);
    assert_eq!(relocation_symbol_name(&object, relocation), "_tls_variable");
    let (_, pageoff) = relocations
        .iter()
        .find(|(offset, _)| *offset == object_sequence as u64 + 4)
        .expect("the TLVP page-offset relocation exists");
    assert_eq!(
        pageoff.flags(),
        RelocationFlags::MachO {
            r_type: macho::ARM64_RELOC_TLVP_LOAD_PAGEOFF12,
            r_pcrel: false,
            r_length: 2,
        }
    );
    assert_eq!(pageoff.addend(), 0);
    assert_eq!(relocation_symbol_name(&object, pageoff), "_tls_variable");
}

#[test]
fn aarch64_macho_tls_address_matches_tlv_oracle() {
    check_aarch64_macho_tls_address_matches_tlv_oracle();
}

fn check_aarch64_macho_tls_pointer_constant_adds_after_tls_address() {
    let record = tls_function_record(AARCH64_MACOS, SymbolKind::ThreadLocal, true)
        .expect("AArch64 Mach-O TLS pointer constant generation succeeds");
    let text = &record.sections()[0].bytes;
    let sequence = tlv_sequence_offset(text).expect("the text has the Mach-O TLV oracle");
    let tail = &text[sequence + TLV_SEQUENCE.len()..];
    let add_x0_three = [0x00, 0x0c, 0x00, 0x91];
    assert!(
        tail.starts_with(&add_x0_three),
        "the TLS constant addend is not added after the TLS address: {text:02x?}"
    );
}

#[test]
fn aarch64_macho_tls_pointer_constant_adds_after_tls_address() {
    check_aarch64_macho_tls_pointer_constant_adds_after_tls_address();
}

fn thread_vars_relocations(object: &object::File<'_>, index: object::read::SectionIndex) {
    let section = object
        .section_by_index(index)
        .expect("the TLS variables section parses");
    let relocations = section.relocations().collect::<Vec<_>>();
    assert_eq!(relocations.len(), 2);
    let flags = RelocationFlags::MachO {
        r_type: macho::ARM64_RELOC_UNSIGNED,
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

fn check_aarch64_macho_tls_static_uses_thread_data_and_thread_vars() {
    let record =
        tls_static_record(AARCH64_MACOS).expect("AArch64 Mach-O TLS static generation succeeds");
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
fn aarch64_macho_tls_static_uses_thread_data_and_thread_vars() {
    check_aarch64_macho_tls_static_uses_thread_data_and_thread_vars();
}

fn check_aarch64_macho_empty_tls_static_has_a_nonempty_macho_subsection() {
    let mut raw = tls_static_raw(AARCH64_MACOS);
    raw.body.allocations[0].bytes.clear();
    let record = generate_raw(raw).expect("empty AArch64 Mach-O TLS static generation succeeds");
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
fn aarch64_macho_empty_tls_static_has_a_nonempty_macho_subsection() {
    check_aarch64_macho_empty_tls_static_has_a_nonempty_macho_subsection();
}

fn check_aarch64_macho_tls_shape_boundaries_are_typed_refusals() {
    expect_tls_refusal(
        tls_function_record(AARCH64_MACOS, SymbolKind::Data, false),
        "a non-TLS symbol in an AArch64 Mach-O TLS address",
    );
    let mut custom = tls_static_raw(AARCH64_MACOS);
    custom.body.section = Some(".custom".to_owned());
    expect_tls_refusal(
        generate_raw(custom),
        "a custom-section AArch64 Mach-O TLS static",
    );
}

#[test]
fn aarch64_macho_tls_shape_boundaries_are_typed_refusals() {
    check_aarch64_macho_tls_shape_boundaries_are_typed_refusals();
}
