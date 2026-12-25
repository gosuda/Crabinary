//! Serialization of code records to target object files.

mod coff;
mod macho_version;

use std::collections::BTreeMap;

use object::write::{
    MachOBuildVersion, Object, Relocation as ObjectRelocation, RelocationEncoding, RelocationFlags,
    RelocationKind, SectionFlags, SectionId, SectionKind as ObjectSectionKind,
    Symbol as ObjectSymbol, SymbolFlags, SymbolKind as ObjectSymbolKind, SymbolScope,
    SymbolSection,
};
use object::{BinaryFormat, Endianness, FileFlags};
use object::{elf, macho, pe};

use super::record::{
    CodeRecord, ObjectFormat, RelocKind, SectionKind, SectionRecord, SymbolKind, SymbolLinkage,
    SymbolRecord,
};

/// A failure to serialize a code record.
#[derive(Debug)]
pub enum RecordError {
    /// The section index is out of range.
    SectionIndex(usize),
    /// The symbol index is out of range.
    SymbolIndex(usize),
    /// The object format has no representation of the relocation kind.
    UnsupportedRelocation(RelocKind),
    /// The object format has no representation of the section kind.
    UnsupportedSection(SectionKind),
    /// The object writer rejected a relocation.
    Relocation(object::write::Error),
    /// The object writer rejected the record.
    Write(object::write::Error),
    /// The Mach-O writer output does not have the shape this crate writes.
    MalformedMachO,
}

impl std::fmt::Display for RecordError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            RecordError::SectionIndex(index) => {
                write!(f, "cannot serialize the code record: section index {index}")
            }
            RecordError::SymbolIndex(index) => {
                write!(f, "cannot serialize the code record: symbol index {index}")
            }
            RecordError::UnsupportedRelocation(kind) => {
                write!(
                    f,
                    "cannot serialize the code record: relocation kind {kind:?}"
                )
            }
            RecordError::UnsupportedSection(kind) => {
                write!(f, "cannot serialize the code record: section kind {kind:?}")
            }
            RecordError::Relocation(cause) | RecordError::Write(cause) => {
                write!(f, "cannot serialize the code record: {cause}")
            }
            RecordError::MalformedMachO => {
                write!(
                    f,
                    "cannot serialize the code record: malformed Mach-O output"
                )
            }
        }
    }
}

impl std::error::Error for RecordError {}

impl CodeRecord {
    /// The relocatable object of the record.
    ///
    /// # Errors
    ///
    /// A symbol, section or relocation is not accepted by the object writer.
    pub fn object(&self) -> Result<Object<'static>, RecordError> {
        let format = self.object_format();
        let mut object = empty_object(format);
        let sections = add_sections(&mut object, format, self.sections())?;
        let symbols = add_symbols(&mut object, self.symbols(), &sections);
        add_relocations(&mut object, format, self.relocations(), &sections, &symbols)?;
        Ok(object)
    }

    /// The bytes of the relocatable object of the record.
    ///
    /// # Errors
    ///
    /// The object writer fails.
    pub fn emit(&self) -> Result<Vec<u8>, RecordError> {
        let format = self.object_format();
        let object = self.object()?;
        let bytes = object.write().map_err(RecordError::Write)?;
        if format.binary_format() != BinaryFormat::MachO {
            return Ok(bytes);
        }
        match format.macho_target() {
            Some(target) => macho_version::rewrite(bytes, target),
            None => Ok(bytes),
        }
    }
}

fn empty_object(format: ObjectFormat) -> Object<'static> {
    let mut object = Object::new(
        format.binary_format(),
        format.architecture(),
        Endianness::Little,
    );
    if format.binary_format() == BinaryFormat::Elf {
        object.flags = FileFlags::Elf {
            os_abi: elf::ELFOSABI_NONE,
            abi_version: 0,
            e_flags: elf::FileFlags(0),
        };
    }
    if format.binary_format() == BinaryFormat::MachO {
        object.set_subsections_via_symbols();
        if let Some(target) = format.macho_target() {
            let mut build = MachOBuildVersion::default();
            build.platform = target.platform();
            build.minos = target.minos();
            object.set_macho_build_version(build);
        }
    }
    object
}

fn add_sections(
    object: &mut Object<'static>,
    format: ObjectFormat,
    records: &[SectionRecord],
) -> Result<Vec<SectionId>, RecordError> {
    let mut sections = Vec::with_capacity(records.len());
    for section in records {
        let (segment, name) = object_section_name(format, section)?;
        let id = object.add_section(segment, name, object_section_kind(section.kind));
        if format.binary_format() == BinaryFormat::Elf {
            *object.section_flags_mut(id) = object_section_flags(section.kind);
        }
        object.append_section_data(id, &section.bytes, section.align.max(1));
        sections.push(id);
    }
    Ok(sections)
}

fn add_symbols(
    object: &mut Object<'static>,
    records: &[SymbolRecord],
    sections: &[SectionId],
) -> Vec<object::write::SymbolId> {
    records
        .iter()
        .map(|symbol| object.add_symbol(object_symbol(symbol, sections)))
        .collect()
}

fn add_relocations(
    object: &mut Object<'static>,
    format: ObjectFormat,
    records: &[super::record::RelocationRecord],
    sections: &[SectionId],
    symbols: &[object::write::SymbolId],
) -> Result<(), RecordError> {
    let mut refptrs = BTreeMap::new();
    for reloc in records {
        let section = *sections
            .get(reloc.section)
            .ok_or(RecordError::SectionIndex(reloc.section))?;
        let mut symbol = *symbols
            .get(reloc.symbol)
            .ok_or(RecordError::SymbolIndex(reloc.symbol))?;
        if format == ObjectFormat::COFF_AARCH64
            && matches!(
                reloc.kind,
                RelocKind::Aarch64AdrGotPage21 | RelocKind::Aarch64Ld64GotLo12Nc
            )
        {
            symbol = coff::aarch64_refptr(object, symbol, &mut refptrs)?;
        }
        object
            .add_relocation(
                section,
                ObjectRelocation {
                    offset: reloc.offset,
                    symbol,
                    addend: reloc.addend,
                    flags: object_reloc_flags(reloc.kind, format)?,
                },
            )
            .map_err(RecordError::Relocation)?;
    }
    Ok(())
}

fn object_section_name(
    format: ObjectFormat,
    section: &SectionRecord,
) -> Result<(Vec<u8>, Vec<u8>), RecordError> {
    if format.binary_format() != BinaryFormat::MachO {
        return Ok((Vec::new(), section.name.as_bytes().to_vec()));
    }
    let names = match section.kind {
        SectionKind::Text => (&b"__TEXT"[..], &b"__text"[..]),
        SectionKind::ReadOnlyData => (&b"__TEXT"[..], &b"__const"[..]),
        SectionKind::ReadOnlyDataWithRel => (&b"__DATA"[..], &b"__const"[..]),
        SectionKind::Data => (&b"__DATA"[..], &b"__data"[..]),
        SectionKind::UninitializedData => (&b"__DATA"[..], &b"__bss"[..]),
        SectionKind::Unwind | SectionKind::Debug | SectionKind::Linker => {
            return Err(RecordError::UnsupportedSection(section.kind));
        }
    };
    Ok((names.0.to_vec(), names.1.to_vec()))
}

fn object_section_kind(kind: SectionKind) -> ObjectSectionKind {
    match kind {
        SectionKind::Text => ObjectSectionKind::Text,
        SectionKind::ReadOnlyData | SectionKind::Debug => ObjectSectionKind::ReadOnlyData,
        SectionKind::ReadOnlyDataWithRel | SectionKind::Unwind => {
            ObjectSectionKind::ReadOnlyDataWithRel
        }
        SectionKind::Data => ObjectSectionKind::Data,
        SectionKind::UninitializedData => ObjectSectionKind::UninitializedData,
        SectionKind::Linker => ObjectSectionKind::Linker,
    }
}

fn object_section_flags(kind: SectionKind) -> SectionFlags {
    let writable = elf::SHF_ALLOC | elf::SHF_WRITE;
    let sh_flags = match kind {
        SectionKind::Text => elf::SHF_ALLOC | elf::SHF_EXECINSTR,
        SectionKind::ReadOnlyData | SectionKind::Unwind => elf::SHF_ALLOC,
        SectionKind::ReadOnlyDataWithRel | SectionKind::Data | SectionKind::UninitializedData => {
            writable
        }
        SectionKind::Debug | SectionKind::Linker => elf::SectionFlags(0),
    };
    let sh_type = match kind {
        SectionKind::UninitializedData => elf::SHT_NOBITS,
        _ => elf::SHT_PROGBITS,
    };
    SectionFlags::Elf { sh_type, sh_flags }
}

fn object_symbol_kind(kind: SymbolKind) -> ObjectSymbolKind {
    match kind {
        SymbolKind::Function => ObjectSymbolKind::Text,
        SymbolKind::Data => ObjectSymbolKind::Data,
        SymbolKind::Label => ObjectSymbolKind::Label,
    }
}

/// The object writer uses `st_info` and `st_other` of the record only for
/// protected symbols; every other binding follows from the linkage.
fn object_symbol_flags(kind: SymbolKind) -> SymbolFlags<SectionId, object::write::SymbolId> {
    let ty = match kind {
        SymbolKind::Function => elf::STT_FUNC,
        SymbolKind::Data => elf::STT_OBJECT,
        SymbolKind::Label => elf::STT_NOTYPE,
    };
    SymbolFlags::Elf {
        st_info: elf::SymbolInfo::new(elf::STB_GLOBAL, ty),
        st_other: elf::SymbolOther(elf::STV_PROTECTED.0),
    }
}

fn object_symbol(record: &SymbolRecord, sections: &[SectionId]) -> ObjectSymbol {
    let (scope, section) = match record.section {
        Some(index) => (
            SymbolScope::Dynamic,
            SymbolSection::Section(sections[index]),
        ),
        None => (SymbolScope::Unknown, SymbolSection::Undefined),
    };
    let weak = record.linkage == SymbolLinkage::Weak;
    let (scope, flags) = match record.linkage {
        SymbolLinkage::Import | SymbolLinkage::Export | SymbolLinkage::Weak => {
            (scope, SymbolFlags::None)
        }
        SymbolLinkage::Local => (SymbolScope::Compilation, SymbolFlags::None),
        SymbolLinkage::Hidden => (SymbolScope::Linkage, SymbolFlags::None),
        SymbolLinkage::Protected => (scope, object_symbol_flags(record.kind)),
    };
    ObjectSymbol {
        name: record.name.as_bytes().to_vec(),
        value: record.offset,
        size: record.size,
        kind: object_symbol_kind(record.kind),
        scope,
        weak,
        section,
        flags,
    }
}

fn object_reloc_flags(
    kind: RelocKind,
    format: ObjectFormat,
) -> Result<RelocationFlags, RecordError> {
    if let Some(flags) = generic_reloc_flags(kind) {
        return Ok(flags);
    }
    aarch64_got_reloc_flags(kind, format)
}

fn generic_reloc_flags(kind: RelocKind) -> Option<RelocationFlags> {
    let generic = |kind: RelocationKind, encoding, size| RelocationFlags::Generic {
        kind,
        encoding,
        size,
    };
    Some(match kind {
        RelocKind::Abs4 => generic(RelocationKind::Absolute, RelocationEncoding::Generic, 32),
        RelocKind::Abs8 => generic(RelocationKind::Absolute, RelocationEncoding::Generic, 64),
        RelocKind::PcRel4 => generic(RelocationKind::Relative, RelocationEncoding::Generic, 32),
        RelocKind::GotPcRel4 => {
            generic(RelocationKind::GotRelative, RelocationEncoding::Generic, 32)
        }
        RelocKind::Aarch64Call => generic(
            RelocationKind::Relative,
            RelocationEncoding::AArch64Call,
            26,
        ),
        RelocKind::CallPcRel4 => {
            generic(RelocationKind::Relative, RelocationEncoding::X86Branch, 32)
        }
        RelocKind::CallPltPcRel4 => generic(
            RelocationKind::PltRelative,
            RelocationEncoding::X86Branch,
            32,
        ),
        RelocKind::Aarch64AdrGotPage21 | RelocKind::Aarch64Ld64GotLo12Nc => return None,
    })
}

fn aarch64_got_reloc_flags(
    kind: RelocKind,
    format: ObjectFormat,
) -> Result<RelocationFlags, RecordError> {
    match (kind, format.binary_format()) {
        (RelocKind::Aarch64AdrGotPage21, BinaryFormat::Elf) => Ok(RelocationFlags::Elf {
            r_type: elf::R_AARCH64_ADR_GOT_PAGE,
        }),
        (RelocKind::Aarch64Ld64GotLo12Nc, BinaryFormat::Elf) => Ok(RelocationFlags::Elf {
            r_type: elf::R_AARCH64_LD64_GOT_LO12_NC,
        }),
        (RelocKind::Aarch64AdrGotPage21, BinaryFormat::MachO) => Ok(RelocationFlags::MachO {
            r_type: macho::ARM64_RELOC_GOT_LOAD_PAGE21,
            r_pcrel: true,
            r_length: 2,
        }),
        (RelocKind::Aarch64Ld64GotLo12Nc, BinaryFormat::MachO) => Ok(RelocationFlags::MachO {
            r_type: macho::ARM64_RELOC_GOT_LOAD_PAGEOFF12,
            r_pcrel: false,
            r_length: 2,
        }),
        (RelocKind::Aarch64AdrGotPage21, BinaryFormat::Coff)
            if format.architecture() == object::Architecture::Aarch64 =>
        {
            Ok(RelocationFlags::Coff {
                typ: pe::IMAGE_REL_ARM64_PAGEBASE_REL21,
            })
        }
        (RelocKind::Aarch64Ld64GotLo12Nc, BinaryFormat::Coff)
            if format.architecture() == object::Architecture::Aarch64 =>
        {
            Ok(RelocationFlags::Coff {
                typ: pe::IMAGE_REL_ARM64_PAGEOFFSET_12L,
            })
        }
        _ => Err(RecordError::UnsupportedRelocation(kind)),
    }
}
