use super::*;
use crate::record::SectionKind;

fn nested_allocation_relocation_raw(triple: &str) -> RawInstance {
    let mut raw = static_allocation_relocation_raw(triple);
    raw.body.allocations[1].bytes.resize(16, 0);
    raw.body.allocations[1].relocations = vec![Relocation {
        offset: 0,
        target: RelocTarget::Alloc(AllocId(2)),
        addend: 5,
    }];
    raw.body.allocations.push(Allocation {
        bytes: vec![9, 8, 7, 6],
        align: 4,
        mutable: false,
        relocations: Vec::new(),
    });
    raw
}

fn nested_allocation_relocation_record(triple: &str) -> Result<CodeRecord, Capability> {
    let raw = nested_allocation_relocation_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the nested allocation relocation verifies");
    generate(body, abis, options())
}

fn data_section_indices(bytes: &[u8]) -> Vec<object::read::SectionIndex> {
    object::File::parse(bytes)
        .expect("the emitted bytes parse as an object")
        .sections()
        .filter(|section| {
            matches!(
                section.kind(),
                object::SectionKind::ReadOnlyData
                    | object::SectionKind::ReadOnlyDataWithRel
                    | object::SectionKind::Data
            )
        })
        .map(|section| section.index())
        .collect()
}

fn object_section_at(bytes: &[u8], index: usize) -> object::read::SectionIndex {
    data_section_indices(bytes)[index]
}

fn only_relocation_in_section(bytes: &[u8], index: usize) -> object::read::Relocation {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let index = data_section_indices(bytes)[index];
    let section = object
        .section_by_index(index)
        .expect("the nested relocation section exists");
    let mut relocations = section.relocations();
    let (offset, relocation) = relocations
        .next()
        .expect("the nested allocation relocation exists");
    assert_eq!(offset, 0);
    assert!(relocations.next().is_none());
    relocation
}

fn check_nested_relocation_record(record: &CodeRecord) -> (usize, usize, usize) {
    assert_eq!(record.relocations().len(), 2);
    let root = record
        .relocations()
        .iter()
        .find(|relocation| relocation.section == 0)
        .expect("the root static relocation exists");
    let nested_symbol = &record.symbols()[root.symbol];
    let nested_section = nested_symbol
        .section
        .expect("the root relocation target is defined");
    assert_ne!(nested_section, 0);
    assert_eq!(
        record.sections()[nested_section].kind,
        SectionKind::ReadOnlyDataWithRel
    );

    let nested = record
        .relocations()
        .iter()
        .find(|relocation| relocation.section == nested_section)
        .expect("the nested allocation relocation exists");
    assert_eq!(nested.addend, 5);
    let leaf_symbol = &record.symbols()[nested.symbol];
    let leaf_section = leaf_symbol
        .section
        .expect("the nested relocation target is defined");
    assert_eq!(
        record.sections()[leaf_section].kind,
        SectionKind::ReadOnlyData
    );
    assert_eq!(record.sections()[leaf_section].bytes, [9, 8, 7, 6]);
    (nested_section, leaf_section, nested.symbol)
}

fn check_relocated_allocation_targets_lower_through_object_sections() {
    for triple in [
        X86_64_LINUX,
        AARCH64_LINUX,
        X86_64_MACOS,
        AARCH64_MACOS,
        X86_64_WINDOWS,
        AARCH64_WINDOWS,
    ] {
        let record = nested_allocation_relocation_record(triple)
            .expect("a relocated nested allocation lowers");
        let (nested_section, leaf_section, _) = check_nested_relocation_record(&record);
        let bytes = object_bytes(&record);
        let nested_object_section = object_section_at(&bytes, nested_section);
        let leaf_object_section = object_section_at(&bytes, leaf_section);
        let nested_relocation = only_relocation_in_section(&bytes, nested_section);
        assert_eq!(
            relocation_defined_section(&bytes, &nested_relocation),
            leaf_object_section
        );
        assert_ne!(nested_object_section, leaf_object_section);
    }
}

fn check_nested_allocation_back_reference_uses_root_symbol() {
    let mut raw = nested_allocation_relocation_raw(X86_64_LINUX);
    raw.body.allocations[1].relocations[0].target = RelocTarget::Alloc(AllocId(0));
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the cyclic allocation graph verifies");
    let record = generate(body, abis, options())
        .expect("a nested allocation can reference the root allocation");
    assert_eq!(record.sections().len(), 2);
    let nested = record
        .relocations()
        .iter()
        .find(|relocation| relocation.section == 1)
        .expect("the nested allocation relocation exists");
    assert_eq!(nested.symbol, 0);
}

#[test]
fn nested_allocation_back_reference_uses_root_symbol() {
    check_nested_allocation_back_reference_uses_root_symbol();
}

fn mutable_import_slot_raw(triple: &str) -> RawInstance {
    let mut raw = static_allocation_relocation_raw(triple);
    raw.body.allocations[0].relocations[0].addend = 0;
    raw.body.allocations[1] = Allocation {
        bytes: vec![0; 8],
        align: 8,
        mutable: true,
        relocations: vec![Relocation {
            offset: 0,
            target: RelocTarget::Symbol(SymbolId(0)),
            addend: 0,
        }],
    };
    raw.body.symbols = vec![Symbol {
        name: "extern_weak_import".to_owned(),
        kind: SymbolKind::Data,
        weak: true,
    }];
    raw
}

fn mutable_import_slot_record(triple: &str) -> Result<CodeRecord, Capability> {
    let raw = mutable_import_slot_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the mutable import slot verifies");
    generate(body, abis, options())
}

fn check_mutable_import_slots_lower_through_data_sections() {
    for triple in [
        X86_64_LINUX,
        AARCH64_LINUX,
        X86_64_MACOS,
        AARCH64_MACOS,
        X86_64_WINDOWS,
        AARCH64_WINDOWS,
    ] {
        let record = mutable_import_slot_record(triple).expect("a mutable import slot lowers");
        let slot_symbol = record
            .symbols()
            .iter()
            .find(|symbol| symbol.name == "crab.alloc.1")
            .expect("the import slot symbol exists");
        let slot_section = slot_symbol
            .section
            .expect("the import slot symbol is defined");
        assert_eq!(record.sections()[slot_section].kind, SectionKind::Data);
        let root = record
            .relocations()
            .iter()
            .find(|relocation| relocation.section == 0)
            .expect("the root static relocation exists");
        assert_eq!(record.symbols()[root.symbol].name, "crab.alloc.1");
        let slot = record
            .relocations()
            .iter()
            .find(|relocation| relocation.section == slot_section)
            .expect("the import slot relocation exists");
        let target = &record.symbols()[slot.symbol];
        assert_eq!(target.name, "extern_weak_import");
        assert_eq!(target.linkage, crate::record::SymbolLinkage::Weak);
        assert_eq!(target.section, None);
        let bytes = object_bytes(&record);
        object::File::parse(&bytes[..]).expect("the mutable import slot object parses");
    }
}

#[test]
fn mutable_import_slots_lower_through_data_sections() {
    check_mutable_import_slots_lower_through_data_sections();
}

#[test]
fn relocated_allocation_targets_lower_through_object_sections() {
    check_relocated_allocation_targets_lower_through_object_sections();
}
