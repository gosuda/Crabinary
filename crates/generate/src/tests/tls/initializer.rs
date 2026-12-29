use instance::body::{Symbol, SymbolId, SymbolKind};
use instance::constant::{AllocId, Allocation, RelocTarget, Relocation};
use object::read::{ObjectSection, ObjectSymbol as _, RelocationFlags, RelocationTarget};
use object::{Architecture, BinaryFormat, Object, elf, macho, pe};

use super::{generate_raw, object_bytes, rows::target_rows, tls_static_raw};
use crate::CodeRecord;

enum InitializerTarget {
    Defined {
        local: bool,
        kind: object::SectionKind,
        bytes: Vec<u8>,
    },
    Undefined {
        name: String,
        global: bool,
        weak: bool,
    },
}

type RelocationEvidence = (u64, RelocationFlags, i64, InitializerTarget);

fn tls_initializer_record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut raw = tls_static_raw(triple);
    raw.body.allocations = vec![
        Allocation {
            bytes: vec![0; 8],
            align: 8,
            mutable: false,
            relocations: vec![Relocation {
                offset: 0,
                target: RelocTarget::Alloc(AllocId(1)),
                addend: 3,
            }],
        },
        Allocation {
            bytes: vec![9, 8, 7, 6],
            align: 4,
            mutable: true,
            relocations: Vec::new(),
        },
    ];
    generate_raw(raw)
}

fn relocation_target_shape(
    object: &object::File<'_>,
    relocation: &object::read::Relocation,
) -> InitializerTarget {
    let RelocationTarget::Symbol(index) = relocation.target() else {
        panic!("the TLS initializer relocation targets a symbol")
    };
    let symbol = object
        .symbol_by_index(index)
        .expect("the initializer relocation target symbol parses");
    if symbol.is_undefined() {
        return InitializerTarget::Undefined {
            name: symbol
                .name()
                .expect("the undefined initializer target has a name")
                .to_owned(),
            global: symbol.is_global(),
            weak: symbol.is_weak(),
        };
    }
    let section = object
        .section_by_index(
            symbol
                .section_index()
                .expect("the initializer relocation target is defined"),
        )
        .expect("the initializer relocation target section parses");
    InitializerTarget::Defined {
        local: symbol.is_local(),
        kind: section.kind(),
        bytes: section
            .data()
            .expect("the initializer relocation target section has data")
            .to_vec(),
    }
}

fn tls_section_relocations(
    object: &object::File<'_>,
    format: BinaryFormat,
) -> Vec<RelocationEvidence> {
    let tls_name = match format {
        BinaryFormat::Coff => ".tls$",
        BinaryFormat::MachO => "__thread_data",
        _ => ".tdata",
    };
    let section = object
        .sections()
        .find(|section| section.name() == Ok(tls_name))
        .expect("the TLS initializer section exists");
    section
        .relocations()
        .map(|(offset, relocation)| {
            let target = relocation_target_shape(object, &relocation);
            (offset, relocation.flags(), relocation.addend(), target)
        })
        .collect()
}

fn expected_flags(format: BinaryFormat, architecture: Architecture) -> RelocationFlags {
    match (format, architecture) {
        (BinaryFormat::Elf, Architecture::X86_64) => RelocationFlags::Elf {
            r_type: elf::R_X86_64_64,
        },
        (BinaryFormat::Elf, Architecture::Aarch64) => RelocationFlags::Elf {
            r_type: elf::R_AARCH64_ABS64,
        },
        (BinaryFormat::Coff, Architecture::X86_64) => RelocationFlags::Coff {
            typ: pe::IMAGE_REL_AMD64_ADDR64,
        },
        (BinaryFormat::MachO, Architecture::X86_64) => RelocationFlags::MachO {
            r_type: macho::X86_64_RELOC_UNSIGNED,
            r_pcrel: false,
            r_length: 3,
        },
        (BinaryFormat::MachO, Architecture::Aarch64) => RelocationFlags::MachO {
            r_type: macho::ARM64_RELOC_UNSIGNED,
            r_pcrel: false,
            r_length: 3,
        },
        _ => panic!("the TLS target format is supported"),
    }
}

fn check_initializer_addend_shape(object: &object::File<'_>, format: BinaryFormat, addend: i64) {
    let tls_name = match format {
        BinaryFormat::Coff => ".tls$",
        BinaryFormat::MachO => "__thread_data",
        _ => ".tdata",
    };
    let section = object
        .sections()
        .find(|section| section.name() == Ok(tls_name))
        .expect("the TLS initializer section exists");
    let word = u64::from_le_bytes(
        section
            .data()
            .expect("the TLS initializer section has data")[..8]
            .try_into()
            .expect("the TLS initializer word exists"),
    );
    if format == BinaryFormat::Elf {
        assert_eq!(addend, 3);
        assert_eq!(word, 0);
    } else {
        assert_eq!(addend, 0);
        assert_eq!(word, 3);
    }
}

fn check_tls_initializer_allocation_relocation(
    triple: &str,
    format: BinaryFormat,
    architecture: Architecture,
) {
    let record = tls_initializer_record(triple).expect("TLS initializer generation succeeds");
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS initializer object parses");
    assert_eq!(object.format(), format);
    assert_eq!(object.architecture(), architecture);
    let relocations = tls_section_relocations(&object, format);
    assert_eq!(relocations.len(), 1);
    let (offset, flags, addend, target) = &relocations[0];
    assert_eq!(*offset, 0);
    assert_eq!(*flags, expected_flags(format, architecture));
    let InitializerTarget::Defined { local, kind, bytes } = target else {
        panic!("{triple} allocation initializer target is defined")
    };
    assert!(*local, "{triple} initializer target is local");
    assert_eq!(*kind, object::SectionKind::Data, "{triple} leaf storage");
    assert_eq!(bytes, &[9, 8, 7, 6], "{triple} leaf bytes");
    check_initializer_addend_shape(&object, format, *addend);
}

fn check_tls_initializer_allocation_relocations_match_target_oracles() {
    for (triple, format, architecture) in target_rows() {
        check_tls_initializer_allocation_relocation(triple, format, architecture);
    }
}

fn tls_symbol_initializer_record(
    triple: &str,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut raw = tls_static_raw(triple);
    raw.body.allocations = vec![Allocation {
        bytes: vec![0; 8],
        align: 8,
        mutable: false,
        relocations: vec![Relocation {
            offset: 0,
            target: RelocTarget::Symbol(SymbolId(0)),
            addend: 3,
        }],
    }];
    raw.body.symbols = vec![Symbol {
        name: "ordinary_leaf".to_owned(),
        kind: SymbolKind::Data,
        weak: false,
    }];
    generate_raw(raw)
}

fn expected_imported_name(format: BinaryFormat) -> &'static str {
    if format == BinaryFormat::MachO {
        "_ordinary_leaf"
    } else {
        "ordinary_leaf"
    }
}

fn check_tls_initializer_symbol_relocation(
    triple: &str,
    format: BinaryFormat,
    architecture: Architecture,
) {
    let record =
        tls_symbol_initializer_record(triple).expect("TLS symbol initializer generation succeeds");
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS initializer object parses");
    assert_eq!(object.format(), format);
    assert_eq!(object.architecture(), architecture);
    let relocations = tls_section_relocations(&object, format);
    assert_eq!(relocations.len(), 1);
    let (offset, flags, addend, target) = &relocations[0];
    assert_eq!(*offset, 0);
    assert_eq!(*flags, expected_flags(format, architecture));
    let InitializerTarget::Undefined { name, global, weak } = target else {
        panic!("{triple} ordinary-symbol initializer target is undefined")
    };
    assert_eq!(name, expected_imported_name(format), "{triple} target name");
    assert!(*global, "{triple} ordinary-symbol target is external");
    assert!(!*weak, "{triple} ordinary-symbol target is nonweak");
    check_initializer_addend_shape(&object, format, *addend);
}

fn check_tls_initializer_symbol_relocations_match_target_oracles() {
    for (triple, format, architecture) in target_rows() {
        check_tls_initializer_symbol_relocation(triple, format, architecture);
    }
}

#[test]
fn tls_initializer_allocation_relocations_match_target_oracles() {
    check_tls_initializer_allocation_relocations_match_target_oracles();
}

#[test]
fn tls_initializer_symbol_relocations_match_target_oracles() {
    check_tls_initializer_symbol_relocations_match_target_oracles();
}
