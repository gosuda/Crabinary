//! Merging multiple per-instance code records into one relocatable object record.

use std::borrow::Cow;

use super::{
    CodeRecord, RelocationRecord, SectionKind, SectionRecord, SymbolLinkage, SymbolRecord,
};
use crate::lower::{DebugUnit, Lowered};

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
    let mut merged = CodeRecord::new(format, Vec::new(), Vec::new(), Vec::new());
    for record in records {
        let sec_map = record
            .sections()
            .iter()
            .map(|section| merged.place_section(Cow::Borrowed(section)))
            .collect::<Option<Vec<_>>>()?;
        let symbols = record.symbols().iter().map(Cow::Borrowed);
        let sym_map = merged.append_symbols(symbols, &sec_map)?;
        merged.append_relocations(record.relocations(), &sec_map, &sym_map)?;
    }
    Some(merged)
}

impl CodeRecord {
    pub(crate) fn append_instance(&mut self, item: CodeRecord) -> Option<usize> {
        if self.format != item.format {
            return None;
        }
        let sec_map = item
            .sections
            .into_iter()
            .map(|section| self.place_instance_section(section))
            .collect::<Option<Vec<_>>>()?;
        let sym_map = self.append_symbols(item.symbols.into_iter().map(Cow::Owned), &sec_map)?;
        self.append_relocations(&item.relocations, &sec_map, &sym_map)?;
        sym_map.first().copied()
    }

    pub(crate) fn finish_debug(&mut self, debug: DebugUnit) -> Lowered<()> {
        debug.write(&mut self.sections, &mut self.symbols, &mut self.relocations)
    }

    fn place_instance_section(&mut self, section: SectionRecord) -> Option<(usize, u64)> {
        if section.kind != SectionKind::Text {
            return self.place_section(Cow::Owned(section));
        }
        let index = self.sections.len();
        self.sections.push(section);
        Some((index, 0))
    }

    fn place_section(&mut self, section: Cow<'_, SectionRecord>) -> Option<(usize, u64)> {
        let align = section.align.max(1);
        if let Some(index) = self
            .sections
            .iter()
            .position(|existing| existing.name == section.name && existing.kind == section.kind)
        {
            return append_to_existing(&mut self.sections[index], index, &section, align);
        }
        let index = self.sections.len();
        let mut owned = section.into_owned();
        owned.align = align;
        self.sections.push(owned);
        Some((index, 0))
    }

    fn append_symbols<'a>(
        &mut self,
        incoming: impl Iterator<Item = Cow<'a, SymbolRecord>>,
        sec_map: &[(usize, u64)],
    ) -> Option<Vec<usize>> {
        incoming
            .map(|symbol| self.place_symbol(symbol, sec_map))
            .collect()
    }

    fn place_symbol(
        &mut self,
        symbol: Cow<'_, SymbolRecord>,
        sec_map: &[(usize, u64)],
    ) -> Option<usize> {
        let Some(old_sec) = symbol.section else {
            return Some(self.intern_import(symbol));
        };
        let &(new_sec, base_offset) = sec_map.get(old_sec)?;
        let mut placed = symbol.into_owned();
        placed.section = Some(new_sec);
        placed.offset = base_offset.checked_add(placed.offset)?;
        Some(self.define_symbol(placed))
    }

    fn intern_import(&mut self, symbol: Cow<'_, SymbolRecord>) -> usize {
        if let Some(index) = self.find_non_local(&symbol.name) {
            return index;
        }
        let index = self.symbols.len();
        self.symbols.push(symbol.into_owned());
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
