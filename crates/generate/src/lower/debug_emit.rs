//! Serialization of `gimli::write::Sections` buffers and relocations into [`CodeRecord`](crate::CodeRecord) entries.

use gimli::write::{
    EndianVec, RelocateWriter, Relocation as DwarfRelocation, RelocationTarget as DwarfRelocTarget,
    Sections,
};
use gimli::{LittleEndian, SectionId};

use super::{Lowered, unsupported};
use crate::record::{
    RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind, SymbolLinkage,
    SymbolRecord,
};

pub(super) type DebugOutput<'a> = (
    &'a mut Vec<SectionRecord>,
    &'a mut Vec<SymbolRecord>,
    &'a mut Vec<RelocationRecord>,
);

#[derive(Clone)]
pub(super) struct DebugBuffer {
    writer: EndianVec<LittleEndian>,
    relocations: Vec<DwarfRelocation>,
}

impl DebugBuffer {
    pub(super) fn new() -> DebugBuffer {
        DebugBuffer {
            writer: EndianVec::new(LittleEndian),
            relocations: Vec::new(),
        }
    }
}

impl RelocateWriter for DebugBuffer {
    type Writer = EndianVec<LittleEndian>;

    fn writer(&self) -> &Self::Writer {
        &self.writer
    }

    fn writer_mut(&mut self) -> &mut Self::Writer {
        &mut self.writer
    }

    fn relocate(&mut self, relocation: DwarfRelocation) {
        self.relocations.push(relocation);
    }
}

pub(super) fn append_dwarf_sections(
    dwarf_sections: &mut Sections<DebugBuffer>,
    targets: &[usize],
    (sections, symbols, relocations): DebugOutput<'_>,
) -> Lowered<()> {
    let mut emitted = Vec::new();
    dwarf_sections.for_each_mut(|id, buffer| {
        if buffer.writer.slice().is_empty() {
            return Ok(());
        }
        let section = sections.len();
        sections.push(SectionRecord {
            name: id.name().to_owned(),
            kind: SectionKind::Debug,
            align: 1,
            bytes: buffer.writer.take(),
        });
        emitted.push((id, symbols.len()));
        symbols.push(SymbolRecord {
            name: format!("crab{}", id.name()),
            kind: SymbolKind::Data,
            linkage: SymbolLinkage::Local,
            section: Some(section),
            offset: 0,
            size: 0,
        });
        for reloc in &buffer.relocations {
            let (symbol, kind) = translate_dwarf_reloc(reloc, &emitted, targets)?;
            let offset = u64::try_from(reloc.offset).map_err(|_| unsupported())?;
            relocations.push(RelocationRecord {
                section,
                offset,
                symbol,
                kind,
                addend: reloc.addend,
            });
        }
        Ok(())
    })
}

fn translate_dwarf_reloc(
    reloc: &DwarfRelocation,
    emitted: &[(SectionId, usize)],
    targets: &[usize],
) -> Lowered<(usize, RelocKind)> {
    if reloc.eh_pe.is_some() {
        return Err(unsupported());
    }
    match (reloc.target, reloc.size) {
        (DwarfRelocTarget::Symbol(index), 8) => {
            let symbol = *targets.get(index).ok_or_else(unsupported)?;
            Ok((symbol, RelocKind::Abs8))
        }
        (DwarfRelocTarget::Section(target_id), 4) => {
            let &(_, symbol) = emitted
                .iter()
                .find(|(id, _)| *id == target_id)
                .ok_or_else(unsupported)?;
            Ok((symbol, RelocKind::SecRel4))
        }
        _ => Err(unsupported()),
    }
}
