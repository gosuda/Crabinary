use object::read::SectionIndex;
use object::read::coff::Symbol as CoffSymbol;

use super::*;

fn weak_zero_data_variant_record(triple: &str, linkage: Linkage) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.linkage = linkage;
    generate_raw(raw)
}

fn check_weak_zero_data_record(record: &CodeRecord) {
    assert_eq!(record.sections().len(), 1);
    let section = &record.sections()[0];
    assert_eq!(section.name, ".bss");
    assert_eq!(section.kind, crate::SectionKind::UninitializedData);
    assert_eq!(section.bytes, [0; 8]);
    assert_eq!(section.align, 8);
    let symbol = record
        .symbols()
        .iter()
        .find(|symbol| symbol.name == "static")
        .expect("the weak zero data record symbol exists");
    assert_eq!(symbol.linkage, crate::SymbolLinkage::Weak);
    assert_eq!(symbol.section, Some(0));
    assert_eq!(symbol.offset, 0);
    assert_eq!(symbol.size, 8);
}

fn check_coff_weak_zero_data_alias(bytes: &[u8], bss_index: SectionIndex) {
    let coff: object::read::coff::CoffFile<'_, &[u8], object::pe::ImageFileHeader> =
        object::read::coff::CoffFile::parse(bytes).expect("the COFF object parses");
    let symbols = coff.coff_symbol_table();
    let strings = symbols.strings();
    let (weak_index, weak) = symbols
        .iter()
        .find(|(_, symbol)| symbol.name(strings) == Ok(b"static".as_slice()))
        .expect("the COFF weak external exists");
    assert_eq!(
        weak.storage_class(),
        object::pe::IMAGE_SYM_CLASS_WEAK_EXTERNAL
    );
    assert_eq!(weak.section_number(), object::pe::IMAGE_SYM_UNDEFINED);
    assert_eq!(weak.value(), 0);
    assert!(weak.has_aux_weak_external());
    let aux = symbols
        .aux_weak_external(weak_index)
        .expect("the COFF weak external auxiliary record exists");
    let default = symbols
        .symbol(aux.default_symbol())
        .expect("the COFF weak default symbol exists");
    assert_eq!(
        default.storage_class(),
        object::pe::IMAGE_SYM_CLASS_EXTERNAL
    );
    assert_eq!(default.section(), Some(bss_index));
    assert_eq!(default.value(), 0);
}

fn check_weak_zero_data_object(object: &object::File<'_>, format: BinaryFormat, bytes: &[u8]) {
    let bss = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::UninitializedData && section.name() == Ok(".bss")
        })
        .expect("the weak zero data bss section exists");
    assert_eq!(bss.size(), 8);
    assert_eq!(bss.align(), 8);
    assert!(
        !object
            .sections()
            .any(|section| section.name() == Ok(".data")),
        "weak zero data does not use initialized data"
    );
    let weak = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("static"))
        .expect("the weak zero data object symbol exists");
    assert!(weak.is_weak());
    match format {
        BinaryFormat::Elf => {
            assert!(!weak.is_undefined());
            assert_eq!(weak.section_index(), Some(bss.index()));
            assert_eq!(weak.address(), bss.address());
            assert_eq!(weak.size(), 8);
        }
        BinaryFormat::Coff => {
            assert!(weak.section_index().is_none());
            check_coff_weak_zero_data_alias(bytes, bss.index());
        }
        _ => unreachable!("weak zero data objects are checked only for ELF and COFF"),
    }
}

fn check_weak_zero_data_objects_match_target_oracles() {
    for (triple, format, architecture) in elf_coff_target_rows() {
        let record = weak_zero_data_variant_record(triple, Linkage::WeakAny);
        check_weak_zero_data_record(&record);
        let bytes = object_bytes(&record);
        let object =
            object::File::parse(bytes.as_slice()).expect("the weak zero data object parses");
        assert_eq!(object.format(), format);
        assert_eq!(object.architecture(), architecture);
        check_weak_zero_data_object(&object, format, bytes.as_slice());
    }
}

fn check_odr_and_linkonce_zero_data_stay_initialized() {
    for triple in [X86_64_LINUX, X86_64_WINDOWS] {
        for linkage in [Linkage::WeakOdr, Linkage::LinkOnceAny, Linkage::LinkOnceOdr] {
            assert_eq!(
                weak_zero_data_variant_record(triple, linkage).sections()[0].kind,
                crate::SectionKind::Data
            );
        }
    }
}

#[test]
fn weak_zero_data_objects_match_target_oracles() {
    check_weak_zero_data_objects_match_target_oracles();
}

#[test]
fn odr_and_linkonce_zero_data_stay_initialized() {
    check_odr_and_linkonce_zero_data_stay_initialized();
}
