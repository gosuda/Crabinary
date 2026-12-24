//! The code record of one instance: relocatable machine code with its
//! sections, symbols and relocations (D1).

use std::vec::Vec;

use object::elf;
use object::write::{
    Object, Relocation as ObjectRelocation, RelocationEncoding, RelocationFlags, RelocationKind,
    SectionFlags, SectionId, SectionKind as ObjectSectionKind, Symbol as ObjectSymbol, SymbolFlags,
    SymbolKind as ObjectSymbolKind, SymbolScope, SymbolSection,
};
use object::{Architecture, BinaryFormat, Endianness, FileFlags};

/// The kind of one section of a code record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SectionKind {
    /// Executable machine code.
    Text,
    /// Read-only data without relocations.
    ReadOnlyData,
    /// Read-only data with relocations.
    ReadOnlyDataWithRel,
    /// Writable data.
    Data,
    /// Writable data that starts as zero.
    UninitializedData,
    /// The `.eh_frame` section.
    Unwind,
    /// A debug section.
    Debug,
    /// A section for the linker.
    Linker,
}

/// One section of a code record.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SectionRecord {
    /// The section name, for example `.text`.
    pub name: String,
    /// The kind.
    pub kind: SectionKind,
    /// The alignment in bytes.
    pub align: u64,
    /// The section bytes.
    pub bytes: Vec<u8>,
}

/// What a symbol names.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolKind {
    /// A function.
    Function,
    /// A data object.
    Data,
    /// An address inside a section.
    Label,
}

/// Where a symbol is defined and who can see it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SymbolLinkage {
    /// Defined outside the record.
    Import,
    /// Defined in the record and not visible outside it.
    Local,
    /// Defined in the record, visible inside the linkage unit only.
    Hidden,
    /// Defined in the record, visible outside it.
    Export,
    /// Defined in the record, visible outside it and not interposable.
    Protected,
    /// Defined weakly in the record.
    Weak,
}

/// A symbol that a code record defines or references.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SymbolRecord {
    /// The symbol name.
    pub name: String,
    /// What the symbol names.
    pub kind: SymbolKind,
    /// Where the symbol is defined.
    pub linkage: SymbolLinkage,
    /// The index of the defining section, or `None` for a reference.
    pub section: Option<usize>,
    /// The offset in the defining section.
    pub offset: u64,
    /// The size in bytes.
    pub size: u64,
}

/// The kind of one relocation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RelocKind {
    /// A 26-bit PC-relative `AArch64` call.
    Aarch64Call,
    /// The page of an `AArch64` global-offset-table entry.
    Aarch64AdrGotPage21,
    /// The low bits of an `AArch64` global-offset-table entry.
    Aarch64Ld64GotLo12Nc,
    /// A 32-bit absolute address.
    Abs4,
    /// A 64-bit absolute address.
    Abs8,
    /// A 32-bit PC-relative address.
    PcRel4,
    /// A 32-bit PC-relative call.
    CallPcRel4,
    /// A 32-bit PC-relative call through the procedure linkage table.
    CallPltPcRel4,
    /// A 32-bit PC-relative offset to a global offset table entry.
    GotPcRel4,
}

/// One relocation of a code record.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RelocationRecord {
    /// The index of the relocated section.
    pub section: usize,
    /// The offset of the relocated field in the section.
    pub offset: u64,
    /// The index of the referenced symbol in [`CodeRecord::symbols`].
    pub symbol: usize,
    /// The kind.
    pub kind: RelocKind,
    /// The addend.
    pub addend: i64,
}

/// A failure to serialize a code record.
#[derive(Debug)]
pub enum RecordError {
    /// The section index is out of range.
    SectionIndex(usize),
    /// The symbol index is out of range.
    SymbolIndex(usize),
    /// The object writer rejected a relocation.
    Relocation(object::write::Error),
    /// The object writer rejected the record.
    Write(object::write::Error),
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
            RecordError::Relocation(cause) | RecordError::Write(cause) => {
                write!(f, "cannot serialize the code record: {cause}")
            }
        }
    }
}

impl std::error::Error for RecordError {}

/// The object shape selected by the compilation target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ObjectFormat {
    /// 64-bit little-endian x86 ELF.
    ElfX86_64,
    /// 64-bit little-endian `AArch64` ELF.
    ElfAarch64,
}

/// The relocatable machine code of one instance with its unwind rows, line
/// rows and relocations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeRecord {
    format: ObjectFormat,
    sections: Vec<SectionRecord>,
    symbols: Vec<SymbolRecord>,
    relocations: Vec<RelocationRecord>,
}

impl CodeRecord {
    pub(crate) fn new(
        format: ObjectFormat,
        sections: Vec<SectionRecord>,
        symbols: Vec<SymbolRecord>,
        relocations: Vec<RelocationRecord>,
    ) -> CodeRecord {
        CodeRecord {
            format,
            sections,
            symbols,
            relocations,
        }
    }

    /// The sections, by index.
    #[must_use]
    pub fn sections(&self) -> &[SectionRecord] {
        &self.sections
    }

    /// The symbols, by index.
    #[must_use]
    pub fn symbols(&self) -> &[SymbolRecord] {
        &self.symbols
    }

    /// Each entry patches one offset in its section against the symbol at its `symbol` index, in emission order.
    #[must_use]
    pub fn relocations(&self) -> &[RelocationRecord] {
        &self.relocations
    }

    /// The relocatable object of the record.
    ///
    /// # Errors
    ///
    /// A symbol, section or relocation is not accepted by the object writer.
    pub fn object(&self) -> Result<Object<'static>, RecordError> {
        let architecture = match self.format {
            ObjectFormat::ElfX86_64 => Architecture::X86_64,
            ObjectFormat::ElfAarch64 => Architecture::Aarch64,
        };
        let mut object = Object::new(BinaryFormat::Elf, architecture, Endianness::Little);
        object.flags = FileFlags::Elf {
            os_abi: elf::ELFOSABI_NONE,
            abi_version: 0,
            e_flags: elf::FileFlags(0),
        };
        let sections: Vec<SectionId> = self
            .sections
            .iter()
            .map(|section| {
                let id = object.add_section(
                    Vec::new(),
                    section.name.as_bytes().to_vec(),
                    object_section_kind(section.kind),
                );
                *object.section_flags_mut(id) = object_section_flags(section.kind);
                object.append_section_data(id, &section.bytes, section.align.max(1));
                id
            })
            .collect();
        let symbols: Vec<_> = self
            .symbols
            .iter()
            .map(|symbol| object.add_symbol(object_symbol(symbol, &sections)))
            .collect();
        for reloc in &self.relocations {
            let section = *sections
                .get(reloc.section)
                .ok_or(RecordError::SectionIndex(reloc.section))?;
            let symbol = *symbols
                .get(reloc.symbol)
                .ok_or(RecordError::SymbolIndex(reloc.symbol))?;
            object
                .add_relocation(
                    section,
                    ObjectRelocation {
                        offset: reloc.offset,
                        symbol,
                        addend: reloc.addend,
                        flags: object_reloc_flags(reloc.kind),
                    },
                )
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
        SectionKind::ReadOnlyData | SectionKind::ReadOnlyDataWithRel | SectionKind::Unwind => {
            elf::SHF_ALLOC
        }
        SectionKind::Data | SectionKind::UninitializedData => writable,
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
        RelocKind::Aarch64Call => RelocationFlags::Elf {
            r_type: elf::R_AARCH64_CALL26,
        },
        RelocKind::Aarch64AdrGotPage21 => RelocationFlags::Elf {
            r_type: elf::R_AARCH64_ADR_GOT_PAGE,
        },
        RelocKind::Aarch64Ld64GotLo12Nc => RelocationFlags::Elf {
            r_type: elf::R_AARCH64_LD64_GOT_LO12_NC,
        },
        RelocKind::CallPcRel4 | RelocKind::CallPltPcRel4 => RelocationFlags::Generic {
            kind: if kind == RelocKind::CallPltPcRel4 {
                RelocationKind::PltRelative
            } else {
                RelocationKind::Relative
            },
            encoding: RelocationEncoding::X86Branch,
            size: 32,
        },
    }
}
