//! The code record of one instance: relocatable machine code with its
//! sections, symbols and relocations (D1).

pub(crate) mod macho_section;
mod merge;

use std::vec::Vec;

use object::{Architecture, BinaryFormat, macho};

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
    /// Initialized thread-local data.
    Tls,
    /// Thread-local data that starts as zero.
    UninitializedTls,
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
    /// A thread-local data object.
    Tls,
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
    /// Defined weakly in the record or referenced weakly from outside it.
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
    /// A 32-bit section-relative offset.
    SecRel4,
    /// A 32-bit PC-relative address.
    PcRel4,
    /// A 64-bit PC-relative address.
    PcRel8,
    /// A 32-bit PC-relative call.
    CallPcRel4,
    /// A 32-bit PC-relative call through the procedure linkage table.
    CallPltPcRel4,
    /// A 32-bit PC-relative offset to a global offset table entry.
    GotPcRel4,
    /// The x86-64 ELF general-dynamic TLS sequence relocation.
    X86ElfTlsGd,
    /// The page of an `AArch64` ELF TLS descriptor.
    Aarch64TlsDescAdrPage21,
    /// The low bits of an `AArch64` ELF TLS descriptor load.
    Aarch64TlsDescLd64Lo12,
    /// The low bits of an `AArch64` ELF TLS descriptor address add.
    Aarch64TlsDescAddLo12,
    /// An `AArch64` ELF TLS descriptor call.
    Aarch64TlsDescCall,
    /// The x86-64 Mach-O thread-local variable reference.
    MachOX86_64Tlv,
    /// The page of an `AArch64` Mach-O thread-local variable pointer.
    MachOAarch64TlsAdrPage21,
    /// The low bits of an `AArch64` Mach-O thread-local variable pointer.
    MachOAarch64TlsAdrPageOff12,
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

/// The Mach-O load command that carries the deployment version.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum MachOVersionCommand {
    Build,
    MinMacOS,
    MinIOS,
}

/// The Apple platform, deployment version and version command of a Mach-O object.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct MachOTarget {
    platform: macho::Platform,
    minos: macho::Version,
    command: MachOVersionCommand,
}

impl MachOTarget {
    pub(crate) fn new(
        platform: macho::Platform,
        minos: macho::Version,
        command: MachOVersionCommand,
    ) -> MachOTarget {
        MachOTarget {
            platform,
            minos,
            command,
        }
    }

    pub(crate) fn platform(self) -> macho::Platform {
        self.platform
    }

    pub(crate) fn minos(self) -> macho::Version {
        self.minos
    }

    pub(crate) fn command(self) -> MachOVersionCommand {
        self.command
    }
}

/// The object shape selected by the compilation target.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct ObjectFormat {
    binary_format: BinaryFormat,
    architecture: Architecture,
    macho_target: Option<MachOTarget>,
}

impl ObjectFormat {
    pub(crate) const ELF_X86_64: ObjectFormat = ObjectFormat {
        binary_format: BinaryFormat::Elf,
        architecture: Architecture::X86_64,
        macho_target: None,
    };
    pub(crate) const ELF_AARCH64: ObjectFormat = ObjectFormat {
        binary_format: BinaryFormat::Elf,
        architecture: Architecture::Aarch64,
        macho_target: None,
    };
    pub(crate) const COFF_X86_64: ObjectFormat = ObjectFormat {
        binary_format: BinaryFormat::Coff,
        architecture: Architecture::X86_64,
        macho_target: None,
    };
    pub(crate) const COFF_AARCH64: ObjectFormat = ObjectFormat {
        binary_format: BinaryFormat::Coff,
        architecture: Architecture::Aarch64,
        macho_target: None,
    };

    pub(crate) fn macho(architecture: Architecture, target: MachOTarget) -> ObjectFormat {
        ObjectFormat {
            binary_format: BinaryFormat::MachO,
            architecture,
            macho_target: Some(target),
        }
    }

    pub(crate) fn binary_format(self) -> BinaryFormat {
        self.binary_format
    }

    pub(crate) fn architecture(self) -> Architecture {
        self.architecture
    }

    pub(crate) fn macho_target(self) -> Option<MachOTarget> {
        self.macho_target
    }

    pub(crate) fn is_macho(self) -> bool {
        self.binary_format == BinaryFormat::MachO
    }

    pub(crate) fn supports_elf_tls(self) -> bool {
        self.binary_format == BinaryFormat::Elf
            && matches!(
                self.architecture,
                Architecture::X86_64 | Architecture::Aarch64
            )
    }

    pub(crate) fn supports_tls(self) -> bool {
        self.supports_elf_tls()
            || (self.binary_format == BinaryFormat::MachO
                && matches!(
                    self.architecture,
                    Architecture::X86_64 | Architecture::Aarch64
                ))
            || (self.binary_format == BinaryFormat::Coff
                && self.architecture == Architecture::X86_64)
    }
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

    pub(crate) fn object_format(&self) -> ObjectFormat {
        self.format
    }

    /// Merges a non-empty slice of records sharing one object format into one record.
    #[must_use]
    pub fn merge(records: &[CodeRecord]) -> Option<CodeRecord> {
        merge::merge_records(records)
    }
}
