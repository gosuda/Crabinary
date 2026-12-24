//! Assembly of the sections, symbols and relocations of one code record.

use crate::record::{
    CodeRecord, RelocationRecord, SectionKind, SectionRecord, SymbolKind, SymbolLinkage,
    SymbolRecord,
};

/// A code record under construction.
#[derive(Default)]
pub(crate) struct ObjectBuilder {
    sections: Vec<SectionRecord>,
    symbols: Vec<SymbolRecord>,
    relocations: Vec<RelocationRecord>,
}

impl ObjectBuilder {
    /// Adds a section and returns its index.
    pub(crate) fn section(
        &mut self,
        name: String,
        kind: SectionKind,
        align: u64,
        bytes: Vec<u8>,
    ) -> usize {
        self.sections.push(SectionRecord {
            name,
            kind,
            align,
            bytes,
        });
        self.sections.len() - 1
    }

    /// The size of a section added before.
    pub(crate) fn section_size(&self, section: usize) -> u64 {
        self.sections
            .get(section)
            .map_or(0, |record| record.bytes.len() as u64)
    }

    /// Adds a defined symbol and returns its index.
    pub(crate) fn symbol(&mut self, symbol: SymbolRecord) -> usize {
        self.symbols.push(symbol);
        self.symbols.len() - 1
    }

    /// Adds a symbol local to the object at the start of a section.
    pub(crate) fn label(&mut self, name: String, section: usize) -> usize {
        self.symbol(SymbolRecord {
            name,
            kind: SymbolKind::Label,
            linkage: SymbolLinkage::Local,
            section: Some(section),
            offset: 0,
            size: 0,
        })
    }

    /// The symbol of this name, importing it when the record does not have it.
    pub(crate) fn import(&mut self, name: &str, kind: SymbolKind, linkage: SymbolLinkage) -> usize {
        if let Some(index) = self.symbols.iter().position(|symbol| symbol.name == name) {
            return index;
        }
        self.symbol(SymbolRecord {
            name: name.to_owned(),
            kind,
            linkage,
            section: None,
            offset: 0,
            size: 0,
        })
    }

    pub(crate) fn relocate(&mut self, relocation: RelocationRecord) {
        self.relocations.push(relocation);
    }

    pub(crate) fn finish(self) -> CodeRecord {
        CodeRecord::new(self.sections, self.symbols, self.relocations)
    }
}
