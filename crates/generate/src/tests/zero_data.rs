use instance::body::{Linkage, Visibility};
use instance::constant::{AllocId, RelocTarget, Relocation};
use instance::record::RawInstance;
use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _};
use object::{Architecture, BinaryFormat, Object};

use super::{
    AARCH64_ANDROID, AARCH64_LINUX, X86_64_ANDROID, X86_64_LINUX, object_bytes, options, static_raw,
};
use crate::CodeRecord;

mod merged_external;
mod weak;

const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_IOS: &str = "x86_64-apple-ios";
const AARCH64_IOS: &str = "aarch64-apple-ios";
const AARCH64_IOS_SIM: &str = "aarch64-apple-ios-sim";

fn target_rows() -> [(&'static str, BinaryFormat, Architecture); 11] {
    [
        (X86_64_LINUX, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_LINUX, BinaryFormat::Elf, Architecture::Aarch64),
        (X86_64_ANDROID, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_ANDROID, BinaryFormat::Elf, Architecture::Aarch64),
        (X86_64_WINDOWS, BinaryFormat::Coff, Architecture::X86_64),
        (AARCH64_WINDOWS, BinaryFormat::Coff, Architecture::Aarch64),
        (X86_64_MACOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_MACOS, BinaryFormat::MachO, Architecture::Aarch64),
        (X86_64_IOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_IOS, BinaryFormat::MachO, Architecture::Aarch64),
        (AARCH64_IOS_SIM, BinaryFormat::MachO, Architecture::Aarch64),
    ]
}

fn elf_coff_target_rows() -> [(&'static str, BinaryFormat, Architecture); 6] {
    [
        (X86_64_LINUX, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_LINUX, BinaryFormat::Elf, Architecture::Aarch64),
        (X86_64_ANDROID, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_ANDROID, BinaryFormat::Elf, Architecture::Aarch64),
        (X86_64_WINDOWS, BinaryFormat::Coff, Architecture::X86_64),
        (AARCH64_WINDOWS, BinaryFormat::Coff, Architecture::Aarch64),
    ]
}

fn macho_target_rows() -> [(&'static str, BinaryFormat, Architecture); 5] {
    [
        (X86_64_MACOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_MACOS, BinaryFormat::MachO, Architecture::Aarch64),
        (X86_64_IOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_IOS, BinaryFormat::MachO, Architecture::Aarch64),
        (AARCH64_IOS_SIM, BinaryFormat::MachO, Architecture::Aarch64),
    ]
}

fn generate_raw(raw: RawInstance) -> CodeRecord {
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the zero data instance verifies");
    crate::generate(body, abis, options()).expect("zero data generation succeeds")
}

fn internal_zero_data_raw(triple: &str) -> RawInstance {
    let mut raw = static_raw(triple);
    raw.body.linkage = Linkage::Internal;
    raw.body.allocations[0].bytes = vec![0; 8];
    raw.body.allocations[0].align = 8;
    raw.body.allocations[0].mutable = true;
    raw
}

fn internal_zero_data_record(triple: &str) -> CodeRecord {
    generate_raw(internal_zero_data_raw(triple))
}

fn section_name(format: BinaryFormat) -> &'static str {
    match format {
        BinaryFormat::MachO => "__bss",
        _ => ".bss",
    }
}

fn initialized_data_name(format: BinaryFormat) -> &'static str {
    match format {
        BinaryFormat::MachO => "__data",
        _ => ".data",
    }
}

fn symbol_name(format: BinaryFormat, name: &str) -> String {
    if format == BinaryFormat::MachO {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

fn check_zero_data_object(object: &object::File<'_>, format: BinaryFormat) {
    let bss = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::UninitializedData
                && section.name() == Ok(section_name(format))
        })
        .expect("the zero data section exists");
    assert_eq!(bss.size(), 8);
    assert_eq!(bss.align(), 8);
    assert!(
        !object
            .sections()
            .any(|section| section.name() == Ok(initialized_data_name(format))),
        "internal zero data does not use initialized data"
    );
    let name = symbol_name(format, "static");
    let symbol = object
        .symbols()
        .find(|symbol| symbol.name() == Ok(name.as_str()))
        .expect("the zero data symbol exists");
    assert_eq!(symbol.kind(), object::SymbolKind::Data);
    assert_eq!(symbol.section_index(), Some(bss.index()));
    assert_eq!(symbol.address(), bss.address());
}

fn check_zero_data_objects_match_target_oracles() {
    for (triple, format, architecture) in target_rows() {
        let record = internal_zero_data_record(triple);
        assert_eq!(
            record.sections()[0].kind,
            crate::SectionKind::UninitializedData
        );
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the zero data object parses");
        assert_eq!(object.format(), format);
        assert_eq!(object.architecture(), architecture);
        check_zero_data_object(&object, format);
    }
}

fn zero_data_variant_record(triple: &str, name: &str, len: usize, align: u64) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.symbol = name.to_owned();
    raw.body.allocations[0].bytes = vec![0; len];
    raw.body.allocations[0].align = align;
    generate_raw(raw)
}

fn merged_zero_data_record(triple: &str) -> CodeRecord {
    let first = zero_data_variant_record(triple, "first_zero", 4, 4);
    let second = zero_data_variant_record(triple, "second_zero", 8, 8);
    CodeRecord::merge(&[first, second]).expect("zero data records merge")
}

fn check_merged_zero_data_record(record: &CodeRecord) {
    assert_eq!(record.sections().len(), 1);
    let section = &record.sections()[0];
    assert_eq!(section.kind, crate::SectionKind::UninitializedData);
    assert_eq!(section.bytes, [0; 16]);
    assert_eq!(section.align, 8);
    for (name, offset, size) in [("first_zero", 0, 4), ("second_zero", 8, 8)] {
        let symbol = record
            .symbols()
            .iter()
            .find(|symbol| symbol.name == name)
            .expect("the merged zero data symbol exists");
        assert_eq!(symbol.section, Some(0));
        assert_eq!(symbol.offset, offset);
        assert_eq!(symbol.size, size);
    }
}

fn check_merged_zero_data_object(object: &object::File<'_>, format: BinaryFormat) {
    let bss = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::UninitializedData
                && section.name() == Ok(section_name(format))
        })
        .expect("the merged zero data section exists");
    assert_eq!(bss.size(), 16);
    assert_eq!(bss.align(), 8);
    for (name, offset) in [("first_zero", 0), ("second_zero", 8)] {
        let object_name = symbol_name(format, name);
        let symbol = object
            .symbols()
            .find(|symbol| symbol.name() == Ok(object_name.as_str()))
            .expect("the merged zero data object symbol exists");
        assert_eq!(symbol.section_index(), Some(bss.index()));
        assert_eq!(symbol.address(), bss.address() + offset);
    }
}

fn check_merged_zero_data_objects_match_target_oracles() {
    for (triple, format, architecture) in target_rows() {
        let record = merged_zero_data_record(triple);
        check_merged_zero_data_record(&record);
        let bytes = object_bytes(&record);
        let object =
            object::File::parse(bytes.as_slice()).expect("the merged zero data object parses");
        assert_eq!(object.format(), format);
        assert_eq!(object.architecture(), architecture);
        check_merged_zero_data_object(&object, format);
    }
}

fn external_zero_data_record(triple: &str, visibility: Visibility) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.linkage = Linkage::External;
    raw.body.visibility = visibility;
    generate_raw(raw)
}

fn check_external_zero_data_objects_match_target_oracles() {
    for (triple, format, architecture) in elf_coff_target_rows() {
        for visibility in [Visibility::Default, Visibility::Hidden] {
            let record = external_zero_data_record(triple, visibility);
            assert_eq!(
                record.sections()[0].kind,
                crate::SectionKind::UninitializedData
            );
            let bytes = object_bytes(&record);
            let object = object::File::parse(bytes.as_slice())
                .expect("the external zero data object parses");
            assert_eq!(object.format(), format);
            assert_eq!(object.architecture(), architecture);
            check_zero_data_object(&object, format);
            let name = symbol_name(format, "static");
            let symbol = object
                .symbols()
                .find(|symbol| symbol.name() == Ok(name.as_str()))
                .expect("the external zero data symbol exists");
            assert!(!symbol.is_local());
        }
    }
}

fn check_macho_common_zero_data_object(
    record: &CodeRecord,
    format: BinaryFormat,
    architecture: Architecture,
) {
    assert_eq!(record.sections()[0].name, ".common");
    assert_eq!(
        record.sections()[0].kind,
        crate::SectionKind::UninitializedData
    );
    let bytes = object_bytes(record);
    let object =
        object::File::parse(bytes.as_slice()).expect("the Mach-O common zero data object parses");
    assert_eq!(object.format(), format);
    assert_eq!(object.architecture(), architecture);
    let common = object
        .sections()
        .find(|section| {
            section.kind() == object::SectionKind::UninitializedData
                && section.name() == Ok("__common")
        })
        .expect("the Mach-O common zero data section exists");
    assert_eq!(common.size(), 8);
    assert_eq!(common.align(), 8);
    assert!(
        !object
            .sections()
            .any(|section| { matches!(section.name(), Ok("__bss" | "__data")) }),
        "external zero data does not use private bss or initialized data"
    );
    let symbol = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("_static"))
        .expect("the Mach-O common zero data symbol exists");
    assert_eq!(symbol.kind(), object::SymbolKind::Data);
    assert_eq!(symbol.section_index(), Some(common.index()));
    assert_eq!(symbol.address(), common.address());
    assert!(!symbol.is_local());
}

fn check_external_zero_data_objects_match_macho_common_oracles() {
    for (triple, format, architecture) in macho_target_rows() {
        for visibility in [Visibility::Default, Visibility::Hidden] {
            let record = external_zero_data_record(triple, visibility);
            check_macho_common_zero_data_object(&record, format, architecture);
        }
    }
}

fn immutable_zero_data_record(triple: &str) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.allocations[0].mutable = false;
    generate_raw(raw)
}

fn nonzero_data_record(triple: &str) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.allocations[0].bytes[0] = 1;
    generate_raw(raw)
}

fn empty_zero_data_record(triple: &str) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.allocations[0].bytes = Vec::new();
    generate_raw(raw)
}

fn custom_zero_data_record(triple: &str) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.section = Some(".mysec".to_owned());
    generate_raw(raw)
}

fn relocated_zero_data_record(triple: &str) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.allocations[0].relocations = vec![Relocation {
        offset: 0,
        target: RelocTarget::Alloc(AllocId(1)),
        addend: 0,
    }];
    raw.body.allocations.push(instance::constant::Allocation {
        bytes: vec![1],
        align: 1,
        mutable: false,
        relocations: Vec::new(),
    });
    generate_raw(raw)
}

fn weak_zero_data_record(triple: &str) -> CodeRecord {
    let mut raw = internal_zero_data_raw(triple);
    raw.body.linkage = Linkage::WeakAny;
    generate_raw(raw)
}

fn check_zero_data_classification_boundaries_hold() {
    for triple in [X86_64_LINUX, X86_64_WINDOWS, X86_64_MACOS] {
        assert_eq!(
            external_zero_data_record(triple, Visibility::Default).sections()[0].kind,
            crate::SectionKind::UninitializedData
        );
        let weak_kind = if triple == X86_64_MACOS {
            crate::SectionKind::Data
        } else {
            crate::SectionKind::UninitializedData
        };
        assert_eq!(weak_zero_data_record(triple).sections()[0].kind, weak_kind);
        assert_eq!(
            immutable_zero_data_record(triple).sections()[0].kind,
            crate::SectionKind::ReadOnlyData
        );
        assert_eq!(
            nonzero_data_record(triple).sections()[0].kind,
            crate::SectionKind::Data
        );
        assert_eq!(
            empty_zero_data_record(triple).sections()[0].kind,
            crate::SectionKind::Data
        );
        assert_eq!(
            relocated_zero_data_record(triple).sections()[0].kind,
            crate::SectionKind::Data
        );
        if triple != X86_64_MACOS {
            assert_eq!(
                custom_zero_data_record(triple).sections()[0].kind,
                crate::SectionKind::Data
            );
        }
    }
}

#[test]
fn zero_data_objects_match_target_oracles() {
    check_zero_data_objects_match_target_oracles();
}

#[test]
fn merged_zero_data_objects_match_target_oracles() {
    check_merged_zero_data_objects_match_target_oracles();
}

#[test]
fn external_zero_data_objects_match_elf_coff_oracles() {
    check_external_zero_data_objects_match_target_oracles();
}

#[test]
fn external_zero_data_objects_match_macho_common_oracles() {
    check_external_zero_data_objects_match_macho_common_oracles();
}

#[test]
fn zero_data_classification_boundaries_hold() {
    check_zero_data_classification_boundaries_hold();
}
