use object::{Object, elf};

use super::*;

fn word(text: &[u8], offset: usize) -> u32 {
    u32::from_le_bytes([
        text[offset],
        text[offset + 1],
        text[offset + 2],
        text[offset + 3],
    ])
}

fn tlsdesc_sequence(text: &[u8]) -> Option<(usize, u32)> {
    (0..=text.len().saturating_sub(24))
        .step_by(4)
        .find_map(|offset| {
            let adrp = word(text, offset);
            let ldr = word(text, offset + 4);
            let add_lo = word(text, offset + 8);
            let blr = word(text, offset + 12);
            let mrs = word(text, offset + 16);
            let add_thread = word(text, offset + 20);
            let tmp = ldr & 31;
            let valid = adrp == 0x9000_0000
                && ldr & 0xffff_ffe0 == 0xf940_0000
                && (1..30).contains(&tmp)
                && add_lo == 0x9100_0000
                && blr == 0xd63f_0000 | (tmp << 5)
                && mrs == 0xd53b_d040 | tmp
                && add_thread == 0x8b00_0000 | (tmp << 16);
            valid.then_some((offset, tmp))
        })
}

fn check_aarch64_tls_address_matches_tlsdesc_oracle() {
    let record = tls_function_record(AARCH64_LINUX, SymbolKind::ThreadLocal, false)
        .expect("AArch64 ELF TLS address generation succeeds");
    let text = &record.sections()[0].bytes;
    let (sequence, _) = tlsdesc_sequence(text).expect("the text has the TLSDESC oracle");
    let names = relocation_names(&record);
    assert_eq!(names.len(), 4);
    assert!(
        names
            .iter()
            .all(|(name, addend)| { name == "tls_variable" && *addend == 0 })
    );

    let bytes = object_bytes(&record);
    let relocations = object_relocations(&bytes);
    let object_text = text_bytes(&bytes);
    let (object_sequence, _) =
        tlsdesc_sequence(&object_text).expect("the object text has the TLSDESC oracle");
    assert_eq!(object_sequence, sequence);
    let expected = [
        elf::R_AARCH64_TLSDESC_ADR_PAGE21,
        elf::R_AARCH64_TLSDESC_LD64_LO12,
        elf::R_AARCH64_TLSDESC_ADD_LO12,
        elf::R_AARCH64_TLSDESC_CALL,
    ];
    assert_eq!(relocations.len(), expected.len());
    for (index, r_type) in expected.into_iter().enumerate() {
        assert!(
            relocations.iter().any(|(name, flags, addend, offset)| {
                name == "tls_variable"
                    && *flags == (RelocationFlags::Elf { r_type })
                    && *addend == 0
                    && *offset == object_sequence as u64 + (index as u64 * 4)
            }),
            "missing AArch64 TLSDESC relocation {index}: {relocations:?}"
        );
    }
}

#[test]
fn aarch64_tls_address_matches_tlsdesc_oracle() {
    check_aarch64_tls_address_matches_tlsdesc_oracle();
}

fn check_aarch64_tls_pointer_constant_adds_after_tls_address() {
    let record = tls_function_record(AARCH64_LINUX, SymbolKind::ThreadLocal, true)
        .expect("AArch64 ELF TLS pointer constant generation succeeds");
    let text = &record.sections()[0].bytes;
    let (sequence, _) = tlsdesc_sequence(text).expect("the text has the TLSDESC oracle");
    let tail = &text[sequence + 24..];
    assert!(
        tail.chunks_exact(4)
            .any(|instruction| instruction == [0x00, 0x0c, 0x00, 0x91]),
        "the TLS constant addend is not added after the TLS address: {text:02x?}"
    );
}

#[test]
fn aarch64_tls_pointer_constant_adds_after_tls_address() {
    check_aarch64_tls_pointer_constant_adds_after_tls_address();
}

fn check_aarch64_tls_static_uses_tls_section_and_symbol() {
    let record =
        tls_static_record(AARCH64_LINUX).expect("AArch64 ELF TLS static generation succeeds");
    assert_eq!(record.sections()[0].name, ".tdata");
    assert_eq!(record.sections()[0].bytes, [1, 2, 3, 4]);

    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS static object parses");
    let section = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Tls)
        .expect("the object has a TLS section");
    assert_eq!(section.name(), Ok(".tdata"));
    assert_eq!(
        section.data().expect("the TLS section has data"),
        [1, 2, 3, 4]
    );
    let symbol = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("static"))
        .expect("the TLS static symbol exists");
    assert_eq!(symbol.kind(), object::SymbolKind::Tls);
    assert!(!symbol.is_undefined());
}

#[test]
fn aarch64_tls_static_uses_tls_section_and_symbol() {
    check_aarch64_tls_static_uses_tls_section_and_symbol();
}

fn check_aarch64_tls_shape_boundaries_are_typed_refusals() {
    expect_tls_refusal(
        tls_function_record(AARCH64_LINUX, SymbolKind::Data, false),
        "a non-TLS symbol in an AArch64 TLS address",
    );
    let mut custom = tls_static_raw(AARCH64_LINUX);
    custom.body.section = Some(".custom".to_owned());
    expect_tls_refusal(generate_raw(custom), "a custom-section AArch64 TLS static");
}

#[test]
fn aarch64_tls_shape_boundaries_are_typed_refusals() {
    check_aarch64_tls_shape_boundaries_are_typed_refusals();
}
