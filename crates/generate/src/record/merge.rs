//! Merging multiple per-instance code records into one relocatable object record.

use super::{CodeRecord, RelocationRecord, SectionRecord, SymbolLinkage, SymbolRecord};

/// Merges a non-empty slice of records that share one [`ObjectFormat`](super::ObjectFormat).
pub(super) fn merge_records(records: &[CodeRecord]) -> Option<CodeRecord> {
    let first = records.first()?;
    let format = first.object_format();
    if records
        .iter()
        .any(|record| record.object_format() != format)
    {
        return None;
    }
    let mut builder = MergeBuilder::default();
    for record in records {
        builder.append(record)?;
    }
    Some(CodeRecord::new(
        format,
        builder.sections,
        builder.symbols,
        builder.relocations,
    ))
}

#[derive(Default)]
struct MergeBuilder {
    sections: Vec<SectionRecord>,
    symbols: Vec<SymbolRecord>,
    relocations: Vec<RelocationRecord>,
}

impl MergeBuilder {
    fn append(&mut self, record: &CodeRecord) -> Option<()> {
        let sec_map = self.append_sections(record.sections())?;
        let sym_map = self.append_symbols(record.symbols(), &sec_map)?;
        self.append_relocations(record.relocations(), &sec_map, &sym_map)
    }

    fn append_sections(&mut self, incoming: &[SectionRecord]) -> Option<Vec<(usize, u64)>> {
        let mut mapping = Vec::with_capacity(incoming.len());
        for section in incoming {
            mapping.push(self.place_section(section)?);
        }
        Some(mapping)
    }

    fn place_section(&mut self, section: &SectionRecord) -> Option<(usize, u64)> {
        let align = section.align.max(1);
        if let Some(index) = self
            .sections
            .iter()
            .position(|existing| existing.name == section.name && existing.kind == section.kind)
        {
            return append_to_existing(&mut self.sections[index], index, section, align);
        }
        let index = self.sections.len();
        self.sections.push(SectionRecord {
            name: section.name.clone(),
            kind: section.kind,
            align,
            bytes: section.bytes.clone(),
        });
        Some((index, 0))
    }

    fn append_symbols(
        &mut self,
        incoming: &[SymbolRecord],
        sec_map: &[(usize, u64)],
    ) -> Option<Vec<usize>> {
        let mut mapping = Vec::with_capacity(incoming.len());
        for symbol in incoming {
            mapping.push(self.place_symbol(symbol, sec_map)?);
        }
        Some(mapping)
    }

    fn place_symbol(&mut self, symbol: &SymbolRecord, sec_map: &[(usize, u64)]) -> Option<usize> {
        let Some(old_sec) = symbol.section else {
            return Some(self.intern_import(symbol));
        };
        let &(new_sec, base_offset) = sec_map.get(old_sec)?;
        let offset = base_offset.checked_add(symbol.offset)?;
        let placed = SymbolRecord {
            name: symbol.name.clone(),
            kind: symbol.kind,
            linkage: symbol.linkage,
            section: Some(new_sec),
            offset,
            size: symbol.size,
        };
        Some(self.define_symbol(placed))
    }

    fn intern_import(&mut self, symbol: &SymbolRecord) -> usize {
        if let Some(index) = self.find_non_local(&symbol.name) {
            return index;
        }
        let index = self.symbols.len();
        self.symbols.push(symbol.clone());
        index
    }

    fn define_symbol(&mut self, placed: SymbolRecord) -> usize {
        if placed.linkage != SymbolLinkage::Local
            && let Some(index) = self.find_non_local(&placed.name)
            && self.symbols[index].section.is_none()
        {
            self.symbols[index] = placed;
            return index;
        }
        let index = self.symbols.len();
        self.symbols.push(placed);
        index
    }

    fn find_non_local(&self, name: &str) -> Option<usize> {
        self.symbols
            .iter()
            .position(|existing| existing.linkage != SymbolLinkage::Local && existing.name == name)
    }

    fn append_relocations(
        &mut self,
        incoming: &[RelocationRecord],
        sec_map: &[(usize, u64)],
        sym_map: &[usize],
    ) -> Option<()> {
        for reloc in incoming {
            let &(section, base_offset) = sec_map.get(reloc.section)?;
            let &symbol = sym_map.get(reloc.symbol)?;
            let offset = base_offset.checked_add(reloc.offset)?;
            self.relocations.push(RelocationRecord {
                section,
                offset,
                symbol,
                kind: reloc.kind,
                addend: reloc.addend,
            });
        }
        Some(())
    }
}

fn append_to_existing(
    target: &mut SectionRecord,
    index: usize,
    incoming: &SectionRecord,
    align: u64,
) -> Option<(usize, u64)> {
    let current = u64::try_from(target.bytes.len()).ok()?;
    let remainder = current % align;
    let pad = if remainder == 0 { 0 } else { align - remainder };
    let base_offset = current.checked_add(pad)?;
    let new_len = usize::try_from(base_offset).ok()?;
    target.bytes.resize(new_len, 0);
    target.bytes.extend_from_slice(&incoming.bytes);
    target.align = target.align.max(align);
    Some((index, base_offset))
}
