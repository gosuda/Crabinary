//! The code record of one instance: relocatable machine code with its
//! sections, symbols and relocations (D1).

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
    ThreadData,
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
    /// A thread-local data object.
    Tls,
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
    /// A 32-bit PC-relative offset to a general-dynamic TLS descriptor.
    TlsGd,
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

/// The relocatable machine code of one instance with its unwind rows, line
/// rows and relocations.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CodeRecord {
    sections: Vec<SectionRecord>,
    symbols: Vec<SymbolRecord>,
    relocations: Vec<RelocationRecord>,
}

impl CodeRecord {
    pub(crate) fn new(
        sections: Vec<SectionRecord>,
        symbols: Vec<SymbolRecord>,
        relocations: Vec<RelocationRecord>,
    ) -> CodeRecord {
        CodeRecord {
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
}
