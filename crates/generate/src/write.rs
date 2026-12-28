//! Serialization of code records to target object files.

mod coff;
mod debug;
mod macho_version;

use std::collections::BTreeMap;

use object::elf;
use object::write::{
    MachOBuildVersion, Object, Relocation as ObjectRelocation, SectionFlags, SectionId,
    SectionKind as ObjectSectionKind, Symbol as ObjectSymbol, SymbolFlags,
    SymbolKind as ObjectSymbolKind, SymbolScope, SymbolSection,
};
use object::{Architecture, BinaryFormat, Endianness, FileFlags};

use super::record::{
    CodeRecord, ObjectFormat, RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind,
    SymbolLinkage, SymbolRecord,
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
        let symbols = add_symbols(&mut object, format, self.symbols(), &sections);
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
        validate_section_format(format, section.kind)?;
        let (segment, name) = object_section_name(format, section)?;
        let kind =
            if format.binary_format() == BinaryFormat::Coff && section.kind == SectionKind::Tls {
                ObjectSectionKind::Data
            } else {
                object_section_kind(section.kind)
            };
        let id = object.add_section(segment, name, kind);
        if format.binary_format() == BinaryFormat::Elf {
            *object.section_flags_mut(id) = object_section_flags(format, section.kind);
        }
        let bytes = if format.binary_format() == BinaryFormat::MachO && section.bytes.is_empty() {
            &[0][..]
        } else {
            section.bytes.as_slice()
        };
        object.append_section_data(id, bytes, section.align.max(1));
        sections.push(id);
    }
    Ok(sections)
}

fn add_symbols(
    object: &mut Object<'static>,
    format: ObjectFormat,
    records: &[SymbolRecord],
    sections: &[SectionId],
) -> Vec<object::write::SymbolId> {
    records
        .iter()
        .map(|symbol| {
            let id = object.add_symbol(object_symbol(symbol, sections));
            if format.is_macho()
                && symbol.kind == SymbolKind::Tls
                && let Some(section) = symbol.section
            {
                object.set_symbol_data(id, sections[section], symbol.offset, symbol.size);
            }
            id
        })
        .collect()
}

fn add_relocations(
    object: &mut Object<'static>,
    format: ObjectFormat,
    records: &[RelocationRecord],
    sections: &[SectionId],
    symbols: &[object::write::SymbolId],
) -> Result<(), RecordError> {
    let mut refptrs = BTreeMap::new();
    for reloc in records {
        add_one_relocation(object, format, reloc, sections, symbols, &mut refptrs)?;
    }
    Ok(())
}

fn add_one_relocation(
    object: &mut Object<'static>,
    format: ObjectFormat,
    reloc: &RelocationRecord,
    sections: &[SectionId],
    symbols: &[object::write::SymbolId],
    refptrs: &mut BTreeMap<object::write::SymbolId, object::write::SymbolId>,
) -> Result<(), RecordError> {
    let section = *sections
        .get(reloc.section)
        .ok_or(RecordError::SectionIndex(reloc.section))?;
    let mut symbol = *symbols
        .get(reloc.symbol)
        .ok_or(RecordError::SymbolIndex(reloc.symbol))?;
    if format.is_macho() && reloc.kind == RelocKind::SecRel4 {
        return debug::apply_macho_sec_rel4(object, section, reloc.offset, symbol, reloc.addend);
    }
    if is_coff_aarch64_got(format, reloc.kind) {
        symbol = coff::aarch64_refptr(object, symbol, refptrs)?;
    }
    object
        .add_relocation(
            section,
            ObjectRelocation {
                offset: reloc.offset,
                symbol,
                addend: reloc.addend,
                flags: debug::object_reloc_flags(reloc.kind, format)?,
            },
        )
        .map_err(RecordError::Relocation)
}

fn is_coff_aarch64_got(format: ObjectFormat, kind: RelocKind) -> bool {
    format == ObjectFormat::COFF_AARCH64
        && matches!(
            kind,
            RelocKind::Aarch64AdrGotPage21 | RelocKind::Aarch64Ld64GotLo12Nc
        )
}

fn object_section_name(
    format: ObjectFormat,
    section: &SectionRecord,
) -> Result<(Vec<u8>, Vec<u8>), RecordError> {
    if format.binary_format() != BinaryFormat::MachO {
        return Ok((Vec::new(), section.name.as_bytes().to_vec()));
    }
    if section.kind == SectionKind::Debug {
        return debug::macho_debug_section_name(&section.name);
    }
    let names = match section.kind {
        SectionKind::Text => (&b"__TEXT"[..], &b"__text"[..]),
        SectionKind::ReadOnlyData => (&b"__TEXT"[..], &b"__const"[..]),
        SectionKind::ReadOnlyDataWithRel => (&b"__DATA"[..], &b"__const"[..]),
        SectionKind::Data => (&b"__DATA"[..], &b"__data"[..]),
        SectionKind::Tls => (&b"__DATA"[..], &b"__thread_data"[..]),
        SectionKind::UninitializedData => (&b"__DATA"[..], &b"__bss"[..]),
        SectionKind::Unwind | SectionKind::Debug | SectionKind::Linker => {
            return Err(RecordError::UnsupportedSection(section.kind));
        }
    };
    Ok((names.0.to_vec(), names.1.to_vec()))
}

fn validate_section_format(format: ObjectFormat, kind: SectionKind) -> Result<(), RecordError> {
    if kind == SectionKind::Tls && !format.supports_tls() {
        return Err(RecordError::UnsupportedSection(kind));
    }
    Ok(())
}

fn object_section_kind(kind: SectionKind) -> ObjectSectionKind {
    match kind {
        SectionKind::Text => ObjectSectionKind::Text,
        SectionKind::ReadOnlyData => ObjectSectionKind::ReadOnlyData,
        SectionKind::Debug => ObjectSectionKind::Debug,
        SectionKind::ReadOnlyDataWithRel | SectionKind::Unwind => {
            ObjectSectionKind::ReadOnlyDataWithRel
        }
        SectionKind::Data => ObjectSectionKind::Data,
        SectionKind::UninitializedData => ObjectSectionKind::UninitializedData,
        SectionKind::Tls => ObjectSectionKind::Tls,
        SectionKind::Linker => ObjectSectionKind::Linker,
    }
}

fn object_section_flags(format: ObjectFormat, kind: SectionKind) -> SectionFlags {
    let writable = elf::SHF_ALLOC | elf::SHF_WRITE;
    let sh_flags = match kind {
        SectionKind::Text => elf::SHF_ALLOC | elf::SHF_EXECINSTR,
        SectionKind::ReadOnlyData | SectionKind::Unwind => elf::SHF_ALLOC,
        SectionKind::ReadOnlyDataWithRel | SectionKind::Data | SectionKind::UninitializedData => {
            writable
        }
        SectionKind::Tls => writable | elf::SHF_TLS,
        SectionKind::Debug | SectionKind::Linker => elf::SectionFlags(0),
    };
    let sh_type = match kind {
        SectionKind::UninitializedData => elf::SHT_NOBITS,
        SectionKind::Unwind if format.architecture() == Architecture::X86_64 => {
            elf::SHT_X86_64_UNWIND
        }
        _ => elf::SHT_PROGBITS,
    };
    SectionFlags::Elf { sh_type, sh_flags }
}

fn object_symbol_kind(kind: SymbolKind) -> ObjectSymbolKind {
    match kind {
        SymbolKind::Function => ObjectSymbolKind::Text,
        SymbolKind::Data => ObjectSymbolKind::Data,
        SymbolKind::Tls => ObjectSymbolKind::Tls,
        SymbolKind::Label => ObjectSymbolKind::Label,
    }
}

/// The object writer uses `st_info` and `st_other` of the record only for
/// protected symbols; every other binding follows from the linkage.
fn object_symbol_flags(kind: SymbolKind) -> SymbolFlags<SectionId, object::write::SymbolId> {
    let ty = match kind {
        SymbolKind::Function => elf::STT_FUNC,
        SymbolKind::Data => elf::STT_OBJECT,
        SymbolKind::Tls => elf::STT_TLS,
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
