use instance::body::{Body, SymbolKind as BodySymbolKind};
use instance::constant::{AllocId, Allocation, RelocTarget as ConstantRelocTarget, Relocation};
use receipt::capability::capability_for_generate_construct;

use super::{Lowered, immutable_data_name, imported_symbol_index, unsupported};
use crate::record::{
    ObjectFormat, RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind,
    SymbolLinkage, SymbolRecord,
};

pub(super) fn static_relocations(
    body: &Body,
    memory: &Allocation,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    allocation_symbols: &mut Vec<(AllocId, usize)>,
    tls_alloc: Option<AllocId>,
    format: ObjectFormat,
) -> Lowered<Vec<RelocationRecord>> {
    let mut relocations = Vec::new();
    for relocation in &memory.relocations {
        let (symbol, mut nested) = relocation_symbol_index(
            body,
            relocation,
            sections,
            symbols,
            allocation_symbols,
            tls_alloc,
            format,
        )?;
        relocations.append(&mut nested);
        relocations.push(RelocationRecord {
            section: 0,
            offset: relocation.offset,
            symbol,
            kind: RelocKind::Abs8,
            addend: relocation.addend,
        });
    }
    Ok(relocations)
}

pub(super) fn allocation_symbol_index(
    body: &Body,
    id: AllocId,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    allocation_symbols: &mut Vec<(AllocId, usize)>,
    tls_alloc: Option<AllocId>,
    format: ObjectFormat,
) -> Lowered<(usize, Vec<RelocationRecord>)> {
    if let Some((_, index)) = allocation_symbols
        .iter()
        .find(|(allocation, _)| *allocation == id)
    {
        return Ok((*index, Vec::new()));
    }
    let memory = body.allocation(id).ok_or_else(unsupported)?;
    let kind = allocation_section_kind(memory);
    let name = allocation_section_name(memory, format);
    sections.push(SectionRecord {
        name: name.to_owned(),
        kind,
        align: memory.align.max(1),
        bytes: memory.bytes.clone(),
    });
    let section = sections.len() - 1;
    let symbol_name = format!("crab.alloc.{}", id.0);
    if symbols.iter().any(|symbol| symbol.name == symbol_name) {
        return Err(unsupported());
    }
    symbols.push(SymbolRecord {
        name: symbol_name,
        kind: SymbolKind::Data,
        linkage: SymbolLinkage::Local,
        section: Some(section),
        offset: 0,
        size: u64::try_from(memory.bytes.len()).map_err(|_| unsupported())?,
    });
    let index = symbols.len() - 1;
    allocation_symbols.push((id, index));
    let mut allocation_relocations = Vec::new();
    for relocation in &memory.relocations {
        let (symbol, mut nested) = relocation_symbol_index(
            body,
            relocation,
            sections,
            symbols,
            allocation_symbols,
            tls_alloc,
            format,
        )?;
        allocation_relocations.append(&mut nested);
        allocation_relocations.push(RelocationRecord {
            section,
            offset: relocation.offset,
            symbol,
            kind: RelocKind::Abs8,
            addend: relocation.addend,
        });
    }
    Ok((index, allocation_relocations))
}

fn allocation_section_kind(memory: &Allocation) -> SectionKind {
    if memory.mutable {
        return SectionKind::Data;
    }
    if memory.relocations.is_empty() {
        SectionKind::ReadOnlyData
    } else {
        SectionKind::ReadOnlyDataWithRel
    }
}

fn allocation_section_name(memory: &Allocation, format: ObjectFormat) -> &'static str {
    if memory.mutable {
        return ".data";
    }
    if memory.relocations.is_empty() {
        return immutable_data_name(format);
    }
    match format.binary_format() {
        object::BinaryFormat::Coff => ".rdata",
        _ => ".data.rel.ro",
    }
}

fn relocation_symbol_index(
    body: &Body,
    relocation: &Relocation,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    allocation_symbols: &mut Vec<(AllocId, usize)>,
    tls_alloc: Option<AllocId>,
    format: ObjectFormat,
) -> Lowered<(usize, Vec<RelocationRecord>)> {
    match relocation.target {
        ConstantRelocTarget::Symbol(id) => {
            let referenced = body.symbol_ref(id).ok_or_else(unsupported)?;
            if referenced.kind == BodySymbolKind::ThreadLocal {
                return Err(capability_for_generate_construct("thread-local"));
            }
            imported_symbol_index(body, symbols, referenced).map(|index| (index, Vec::new()))
        }
        ConstantRelocTarget::Alloc(id) => {
            if Some(id) == tls_alloc {
                return Err(capability_for_generate_construct("thread-local"));
            }
            allocation_symbol_index(
                body,
                id,
                sections,
                symbols,
                allocation_symbols,
                tls_alloc,
                format,
            )
        }
    }
}
