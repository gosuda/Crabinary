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

const DWARF_SECTIONS: [SectionId; 5] = [
    SectionId::DebugAbbrev,
    SectionId::DebugInfo,
    SectionId::DebugLine,
    SectionId::DebugStr,
    SectionId::DebugLineStr,
];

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

struct EmittedDebugSection {
    id: SectionId,
    section_index: usize,
    symbol_index: usize,
}

fn dwarf_buffer(sections: &Sections<DebugBuffer>, id: SectionId) -> Option<&DebugBuffer> {
    match id {
        SectionId::DebugAbbrev => Some(&sections.debug_abbrev.0),
        SectionId::DebugInfo => Some(&sections.debug_info.0),
        SectionId::DebugLine => Some(&sections.debug_line.0),
        SectionId::DebugStr => Some(&sections.debug_str.0),
        SectionId::DebugLineStr => Some(&sections.debug_line_str.0),
        _ => None,
    }
}

pub(super) fn append_dwarf_sections(
    dwarf_sections: &Sections<DebugBuffer>,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    relocations: &mut Vec<RelocationRecord>,
) -> Lowered<()> {
    let mut emitted = Vec::new();
    for id in DWARF_SECTIONS {
        let Some(buffer) = dwarf_buffer(dwarf_sections, id) else {
            continue;
        };
        if buffer.writer.slice().is_empty() {
            continue;
        }
        let section_index = sections.len();
        sections.push(SectionRecord {
            name: id.name().to_owned(),
            kind: SectionKind::Debug,
            align: 1,
            bytes: buffer.writer.slice().to_vec(),
        });
        let symbol_index = symbols.len();
        symbols.push(SymbolRecord {
            name: format!("crab{}", id.name()),
            kind: SymbolKind::Data,
            linkage: SymbolLinkage::Local,
            section: Some(section_index),
            offset: 0,
            size: 0,
        });
        emitted.push(EmittedDebugSection {
            id,
            section_index,
            symbol_index,
        });
    }
    append_dwarf_relocations(dwarf_sections, &emitted, relocations)
}

fn append_dwarf_relocations(
    dwarf_sections: &Sections<DebugBuffer>,
    emitted: &[EmittedDebugSection],
    relocations: &mut Vec<RelocationRecord>,
) -> Lowered<()> {
    for entry in emitted {
        let buffer = dwarf_buffer(dwarf_sections, entry.id).ok_or_else(unsupported)?;
        for reloc in &buffer.relocations {
            let (symbol, kind) = translate_dwarf_reloc(reloc, emitted)?;
            let offset = u64::try_from(reloc.offset).map_err(|_| unsupported())?;
            relocations.push(RelocationRecord {
                section: entry.section_index,
                offset,
                symbol,
                kind,
                addend: reloc.addend,
            });
        }
    }
    Ok(())
}

fn translate_dwarf_reloc(
    reloc: &DwarfRelocation,
    emitted: &[EmittedDebugSection],
) -> Lowered<(usize, RelocKind)> {
    if reloc.eh_pe.is_some() {
        return Err(unsupported());
    }
    match (reloc.target, reloc.size) {
        (DwarfRelocTarget::Symbol(0), 8) => Ok((0, RelocKind::Abs8)),
        (DwarfRelocTarget::Section(target_id), 4) => {
            let found = emitted.iter().find(|entry| entry.id == target_id);
            Ok((
                found.ok_or_else(unsupported)?.symbol_index,
                RelocKind::SecRel4,
            ))
        }
        _ => Err(unsupported()),
    }
}
