//! ELF serialization of a code record.

use object::elf;
use object::write::{
    Object, Relocation as ObjectRelocation, RelocationEncoding, RelocationFlags, RelocationKind,
    SectionFlags, SectionId, SectionKind as ObjectSectionKind, Symbol as ObjectSymbol, SymbolFlags,
    SymbolKind as ObjectSymbolKind, SymbolScope, SymbolSection,
};
use object::{Architecture, BinaryFormat, Endianness, FileFlags};

use crate::record::{
    CodeRecord, RecordError, RelocKind, SectionKind, SectionRecord, SymbolKind, SymbolLinkage,
    SymbolRecord,
};

impl CodeRecord {
    /// The relocatable object of the record.
    ///
    /// # Errors
    ///
    /// A symbol, section or relocation is not accepted by the object writer.
    pub fn object(&self) -> Result<Object<'static>, RecordError> {
        let mut object = Object::new(BinaryFormat::Elf, Architecture::X86_64, Endianness::Little);
        object.flags = FileFlags::Elf {
            os_abi: elf::ELFOSABI_NONE,
            abi_version: 0,
            e_flags: elf::FileFlags(0),
        };
        let sections: Vec<SectionId> = self
            .sections()
            .iter()
            .map(|section| add_section(&mut object, section))
            .collect();
        let symbols: Vec<_> = self
            .symbols()
            .iter()
            .map(|symbol| object.add_symbol(object_symbol(symbol, &sections)))
            .collect();
        for reloc in self.relocations() {
            let section = *sections
                .get(reloc.section)
                .ok_or(RecordError::SectionIndex(reloc.section))?;
            let symbol = *symbols
                .get(reloc.symbol)
                .ok_or(RecordError::SymbolIndex(reloc.symbol))?;
            let relocation = ObjectRelocation {
                offset: reloc.offset,
                symbol,
                addend: reloc.addend,
                flags: object_reloc_flags(reloc.kind),
            };
            object
                .add_relocation(section, relocation)
                .map_err(RecordError::Relocation)?;
        }
        Ok(object)
    }

    /// The bytes of the relocatable object of the record.
    ///
    /// # Errors
    ///
    /// The object writer fails.
    pub fn emit(&self) -> Result<Vec<u8>, RecordError> {
        let object = self.object()?;
        object.write().map_err(RecordError::Write)
    }
}

fn add_section(object: &mut Object<'static>, section: &SectionRecord) -> SectionId {
    let id = object.add_section(
        Vec::new(),
        section.name.as_bytes().to_vec(),
        object_section_kind(section.kind),
    );
    *object.section_flags_mut(id) = object_section_flags(section.kind);
    object.append_section_data(id, &section.bytes, section.align.max(1));
    id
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
        SectionKind::ThreadData => ObjectSectionKind::Tls,
        SectionKind::Linker => ObjectSectionKind::Linker,
    }
}

/// Relocated constants stay writable until the loader applies RELRO.
fn object_section_flags(kind: SectionKind) -> SectionFlags {
    let writable = elf::SHF_ALLOC | elf::SHF_WRITE;
    let sh_flags = match kind {
        SectionKind::Text => elf::SHF_ALLOC | elf::SHF_EXECINSTR,
        SectionKind::ReadOnlyData | SectionKind::Unwind => elf::SHF_ALLOC,
        SectionKind::ReadOnlyDataWithRel | SectionKind::Data | SectionKind::UninitializedData => {
            writable
        }
        SectionKind::ThreadData => writable | elf::SHF_TLS,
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
        SymbolKind::Tls => ObjectSymbolKind::Tls,
    }
}

/// The object writer uses `st_info` and `st_other` of the record only for
/// protected symbols; every other binding follows from the linkage.
fn object_symbol_flags(kind: SymbolKind) -> SymbolFlags<SectionId, object::write::SymbolId> {
    let ty = match kind {
        SymbolKind::Function => elf::STT_FUNC,
        SymbolKind::Data => elf::STT_OBJECT,
        SymbolKind::Label => elf::STT_NOTYPE,
        SymbolKind::Tls => elf::STT_TLS,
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

fn object_reloc_flags(kind: RelocKind) -> RelocationFlags {
    let generic = |kind: RelocationKind, size| RelocationFlags::Generic {
        kind,
        encoding: RelocationEncoding::Generic,
        size,
    };
    match kind {
        RelocKind::Abs4 => generic(RelocationKind::Absolute, 32),
        RelocKind::Abs8 => generic(RelocationKind::Absolute, 64),
        RelocKind::PcRel4 => generic(RelocationKind::Relative, 32),
        RelocKind::GotPcRel4 => generic(RelocationKind::GotRelative, 32),
        RelocKind::CallPcRel4 => branch(RelocationKind::Relative),
        RelocKind::CallPltPcRel4 => branch(RelocationKind::PltRelative),
        RelocKind::TlsGd => RelocationFlags::Elf {
            r_type: elf::R_X86_64_TLSGD,
        },
    }
}

fn branch(kind: RelocationKind) -> RelocationFlags {
    RelocationFlags::Generic {
        kind,
        encoding: RelocationEncoding::X86Branch,
        size: 32,
    }
}
