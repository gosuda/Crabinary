use super::*;

fn external_zero_variant_record(
    triple: &str,
    name: &str,
    len: usize,
    align: u64,
    visibility: Visibility,
) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.symbol = name.to_owned();
    raw.body.linkage = Linkage::External;
    raw.body.visibility = visibility;
    raw.body.allocations[0].bytes = vec![0; len];
    raw.body.allocations[0].align = align;
    generate_raw(raw)
}

fn merged_external_zero_data_record(triple: &str) -> CodeRecord {
    let first =
        external_zero_variant_record(triple, "first_external_zero", 4, 4, Visibility::Default);
    let second =
        external_zero_variant_record(triple, "second_external_zero", 8, 8, Visibility::Hidden);
    CodeRecord::merge(&[first, second]).expect("external zero data records merge")
}

fn external_zero_section_name(format: BinaryFormat) -> &'static str {
    match format {
        BinaryFormat::MachO => "__common",
        _ => ".bss",
    }
}

fn check_merged_external_zero_data_record(record: &CodeRecord, format: BinaryFormat) {
    assert_eq!(record.sections().len(), 1);
    let section = &record.sections()[0];
    let logical_name = match format {
        BinaryFormat::MachO => ".common",
        _ => ".bss",
    };
    assert_eq!(section.name, logical_name);
    assert_eq!(section.kind, crate::SectionKind::UninitializedData);
    assert_eq!(section.bytes, [0; 16]);
    assert_eq!(section.align, 8);
    for (name, offset, size, linkage) in [
        ("first_external_zero", 0, 4, crate::SymbolLinkage::Export),
        ("second_external_zero", 8, 8, crate::SymbolLinkage::Hidden),
    ] {
        let symbol = record
            .symbols()
            .iter()
            .find(|symbol| symbol.name == name)
            .expect("the merged external zero data symbol exists");
        assert_eq!(symbol.linkage, linkage);
        assert_eq!(symbol.section, Some(0));
        assert_eq!(symbol.offset, offset);
        assert_eq!(symbol.size, size);
    }
}

fn check_merged_external_zero_data_object(
    record: &CodeRecord,
    format: BinaryFormat,
    architecture: Architecture,
) {
    let bytes = object_bytes(record);
    let object =
        object::File::parse(bytes.as_slice()).expect("the merged external zero data object parses");
    assert_eq!(object.format(), format);
    assert_eq!(object.architecture(), architecture);
    let section = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::UninitializedData
                && section.name() == Ok(external_zero_section_name(format))
        })
        .expect("the merged external zero data section exists");
    assert_eq!(section.size(), 16);
    assert_eq!(section.align(), 8);
    for (name, offset) in [("first_external_zero", 0), ("second_external_zero", 8)] {
        let object_name = symbol_name(format, name);
        let symbol = object
            .symbols()
            .find(|symbol| symbol.name() == Ok(object_name.as_str()))
            .expect("the merged external zero data object symbol exists");
        assert_eq!(symbol.kind(), object::SymbolKind::Data);
        assert_eq!(symbol.section_index(), Some(section.index()));
        assert_eq!(symbol.address(), section.address() + offset);
        let expected_scope = match (format, name) {
            (BinaryFormat::Coff, _) | (_, "second_external_zero") => object::SymbolScope::Linkage,
            _ => object::SymbolScope::Dynamic,
        };
        assert_eq!(symbol.scope(), expected_scope);
        assert!(!symbol.is_local());
    }
}

fn check_merged_external_zero_data_objects_match_target_oracles() {
    for (triple, format, architecture) in target_rows() {
        let record = merged_external_zero_data_record(triple);
        check_merged_external_zero_data_record(&record, format);
        check_merged_external_zero_data_object(&record, format, architecture);
    }
}

#[test]
fn merged_external_zero_data_objects_match_target_oracles() {
    check_merged_external_zero_data_objects_match_target_oracles();
}
