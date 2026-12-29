use object::{Object, pe};

use super::*;
use crate::RelocKind;

const COFF_TLS_SEQUENCE: [u8; 26] = [
    0x8b, 0x05, 0, 0, 0, 0, 0x65, 0x48, 0x8b, 0x0c, 0x25, 0x58, 0, 0, 0, 0x48, 0x8b, 0x04, 0xc1,
    0x48, 0x8d, 0x80, 0, 0, 0, 0,
];

fn coff_relocation_evidence(record: &CodeRecord) -> Vec<(String, RelocKind, i64, u64)> {
    record
        .relocations()
        .iter()
        .map(|relocation| {
            (
                record.symbols()[relocation.symbol].name.clone(),
                relocation.kind,
                relocation.addend,
                relocation.offset,
            )
        })
        .collect()
}

fn check_x86_coff_tls_address_matches_tls_index_oracle() {
    let record = tls_function_record(X86_64_WINDOWS, SymbolKind::ThreadLocal, false)
        .expect("x86-64 COFF TLS address generation succeeds");
    let text = &record.sections()[0].bytes;
    let sequence = text
        .windows(COFF_TLS_SEQUENCE.len())
        .position(|window| window == COFF_TLS_SEQUENCE)
        .expect("x86-64 COFF TLS address is the tls-index oracle") as u64;
    assert_eq!(
        coff_relocation_evidence(&record),
        [
            ("_tls_index".to_owned(), RelocKind::PcRel4, -4, sequence + 2),
            (
                "tls_variable".to_owned(),
                RelocKind::SecRel4,
                0,
                sequence + 22,
            ),
        ]
    );
    let tls_index = record
        .symbols()
        .iter()
        .find(|symbol| symbol.name == "_tls_index")
        .expect("the record has a TLS index import");
    assert_eq!(tls_index.kind, crate::SymbolKind::Data);
    assert_eq!(tls_index.linkage, crate::SymbolLinkage::Import);

    let bytes = object_bytes(&record);
    let relocations = object_relocations(&bytes);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS object parses");
    let object_tls_index = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("_tls_index"))
        .expect("the object has a TLS index import");
    assert_eq!(object_tls_index.kind(), object::SymbolKind::Data);
    assert!(object_tls_index.is_undefined());
    let object_text = text_bytes(&bytes);
    let sequence = object_text
        .windows(COFF_TLS_SEQUENCE.len())
        .position(|window| window == COFF_TLS_SEQUENCE)
        .expect("the object text has the COFF TLS sequence") as u64;
    assert_eq!(relocations.len(), 2);
    assert!(
        relocations.iter().any(|(name, flags, addend, offset)| {
            name == "_tls_index"
                && *flags
                    == (RelocationFlags::Coff {
                        typ: pe::IMAGE_REL_AMD64_REL32,
                    })
                && *addend == -4
                && *offset == sequence + 2
        }),
        "the TLS index relocation is not IMAGE_REL_AMD64_REL32: {relocations:?}"
    );
    assert!(
        relocations.iter().any(|(name, flags, addend, offset)| {
            name == "tls_variable"
                && *flags
                    == (RelocationFlags::Coff {
                        typ: pe::IMAGE_REL_AMD64_SECREL,
                    })
                && *addend == 0
                && *offset == sequence + 22
        }),
        "the TLS variable relocation is not IMAGE_REL_AMD64_SECREL: {relocations:?}"
    );
}

#[test]
fn x86_coff_tls_address_matches_tls_index_oracle() {
    check_x86_coff_tls_address_matches_tls_index_oracle();
}

fn check_x86_coff_tls_pointer_constant_adds_after_tls_address() {
    let record = tls_function_record(X86_64_WINDOWS, SymbolKind::ThreadLocal, true)
        .expect("x86-64 COFF TLS pointer constant generation succeeds");
    let text = &record.sections()[0].bytes;
    let sequence = text
        .windows(COFF_TLS_SEQUENCE.len())
        .position(|window| window == COFF_TLS_SEQUENCE)
        .expect("the constant TLS address is the tls-index oracle");
    let tail = &text[sequence + COFF_TLS_SEQUENCE.len()..];
    let imm8_add = [0x48, 0x83, 0xc0, 0x03];
    let imm32_add = [0x48, 0x81, 0xc0, 0x03, 0, 0, 0];
    assert!(
        tail.starts_with(&imm8_add) || tail.starts_with(&imm32_add),
        "the TLS constant addend is not added after the TLS address: {text:02x?}"
    );
}

#[test]
fn x86_coff_tls_pointer_constant_adds_after_tls_address() {
    check_x86_coff_tls_pointer_constant_adds_after_tls_address();
}

fn check_x86_coff_tls_static_uses_tls_section_and_symbol() {
    let record =
        tls_static_record(X86_64_WINDOWS).expect("x86-64 COFF TLS static generation succeeds");
    assert_eq!(record.sections()[0].name, ".tls$");
    assert_eq!(record.sections()[0].bytes, [1, 2, 3, 4]);
    assert_eq!(record.symbols()[0].name, "static");

    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS static object parses");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(".tls$"))
        .expect("the object has a .tls$ section");
    assert_eq!(section.kind(), object::SectionKind::Data);
    assert_eq!(
        section.flags(),
        object::SectionFlags::Coff {
            characteristics: pe::IMAGE_SCN_CNT_INITIALIZED_DATA
                | pe::IMAGE_SCN_MEM_READ
                | pe::IMAGE_SCN_MEM_WRITE
                | pe::IMAGE_SCN_ALIGN_4BYTES,
        }
    );
    assert_eq!(
        section.data().expect("the TLS section has data"),
        [1, 2, 3, 4]
    );
    let symbol = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("static"))
        .expect("the TLS static symbol exists");
    assert_eq!(symbol.kind(), object::SymbolKind::Data);
    assert_eq!(symbol.section_index(), Some(section.index()));
    assert_eq!(symbol.address(), section.address());
}

#[test]
fn x86_coff_tls_static_uses_tls_section_and_symbol() {
    check_x86_coff_tls_static_uses_tls_section_and_symbol();
}

fn check_x86_coff_tls_shape_boundaries_are_typed_refusals() {
    expect_tls_refusal(
        tls_function_record(X86_64_WINDOWS, SymbolKind::Data, false),
        "a non-TLS symbol in an x86-64 COFF TLS address",
    );
    let mut custom = tls_static_raw(X86_64_WINDOWS);
    custom.body.section = Some(".custom".to_owned());
    expect_tls_refusal(
        generate_raw(custom),
        "a custom-section x86-64 COFF TLS static",
    );
}

#[test]
fn x86_coff_tls_shape_boundaries_are_typed_refusals() {
    check_x86_coff_tls_shape_boundaries_are_typed_refusals();
}
