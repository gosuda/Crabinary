//! A gimli writer that records relocations, shared by the unwind and debug
//! sections.

use gimli::LittleEndian;
use gimli::constants::DW_EH_PE_pcrel;
use gimli::write::{EndianVec, RelocateWriter, Relocation};

use crate::lower::Lowered;
use crate::lower::construct;
use crate::record::RelocKind;

/// Section bytes and the relocations that patch them.
#[derive(Clone)]
pub(crate) struct RelocWriter {
    pub(crate) data: EndianVec<LittleEndian>,
    pub(crate) relocations: Vec<Relocation>,
}

impl RelocWriter {
    pub(crate) fn new() -> RelocWriter {
        RelocWriter {
            data: EndianVec::new(LittleEndian),
            relocations: Vec::new(),
        }
    }
}

impl RelocateWriter for RelocWriter {
    type Writer = EndianVec<LittleEndian>;

    fn writer(&self) -> &Self::Writer {
        &self.data
    }

    fn writer_mut(&mut self) -> &mut Self::Writer {
        &mut self.data
    }

    fn relocate(&mut self, relocation: Relocation) {
        self.relocations.push(relocation);
    }
}

/// The ELF relocation for one gimli relocation.
pub(crate) fn reloc_kind(relocation: &Relocation) -> Lowered<RelocKind> {
    let pc_relative = relocation
        .eh_pe
        .map(|encoding| encoding.application() == DW_EH_PE_pcrel);
    match (pc_relative, relocation.size) {
        (Some(true), 4) => Ok(RelocKind::PcRel4),
        (None | Some(false), 4) => Ok(RelocKind::Abs4),
        (None | Some(false), 8) => Ok(RelocKind::Abs8),
        _ => Err(construct("line-info")),
    }
}

pub(crate) fn offset(relocation: &Relocation) -> Lowered<u64> {
    u64::try_from(relocation.offset).map_err(|_| construct("line-info"))
}
