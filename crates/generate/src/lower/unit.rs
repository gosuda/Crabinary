//! The code record of one instance: its section, symbols and relocations.

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::ir::{ExternalName, Function};
use cranelift_codegen::{CompiledCode, MachReloc, RelocTarget};
use instance::body::{
    Body, Linkage, StaticData, SymbolId, SymbolKind as BodySymbolKind, Visibility,
};
use instance::constant::{Allocation, RelocTarget as DataTarget};
use instance::mir::SourceLoc;
use receipt::capability::capability_for_generate_construct;

use super::{Lowered, alloc_symbol_name, unsupported};
use crate::record::{
    CodeRecord, RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind, SymbolLinkage,
    SymbolRecord,
};

const TEXT_ALIGN: u64 = 16;

fn linkage_of(body: &Body) -> SymbolLinkage {
    match body.linkage {
        Linkage::External => match body.visibility {
            Visibility::Default => SymbolLinkage::Export,
            Visibility::Hidden => SymbolLinkage::Hidden,
            Visibility::Protected => SymbolLinkage::Protected,
        },
        Linkage::Internal => SymbolLinkage::Local,
        Linkage::LinkOnceOdr | Linkage::WeakOdr | Linkage::LinkOnceAny | Linkage::WeakAny => {
            SymbolLinkage::Weak
        }
    }
}

pub(super) fn static_record(body: &Body, data: StaticData) -> Lowered<CodeRecord> {
    if data.thread_local {
        return Err(capability_for_generate_construct("thread-local"));
    }
    let memory = body.allocation(data.alloc).ok_or_else(unsupported)?;
    if !memory.relocations.is_empty() {
        return Err(unsupported());
    }
    let (kind, default_name) = if memory.mutable {
        (SectionKind::Data, ".data")
    } else {
        (SectionKind::ReadOnlyData, ".rodata")
    };
    let section = SectionRecord {
        name: section_name(body, default_name),
        kind,
        align: memory.align.max(1),
        bytes: memory.bytes.clone(),
    };
    let symbol = defined_symbol(body, SymbolKind::Data, 0, section.bytes.len())?;
    Ok(CodeRecord::new(vec![section], vec![symbol], Vec::new()))
}

pub(super) fn function_record(
    body: &Body,
    func: &Function,
    compiled: &CompiledCode,
    debug: Option<(&[SourceLoc], u64)>,
) -> Lowered<CodeRecord> {
    let text = SectionRecord {
        name: section_name(body, ".text"),
        kind: SectionKind::Text,
        align: TEXT_ALIGN,
        bytes: compiled.code_buffer().to_vec(),
    };
    let mut sections = vec![text];
    let mut symbols = vec![defined_symbol(
        body,
        SymbolKind::Function,
        0,
        sections[0].bytes.len(),
    )?];
    append_allocations(body, &mut sections, &mut symbols)?;
    let mut relocations = Vec::new();
    for reloc in compiled.buffer.relocs() {
        let (name, kind) = referenced_symbol(body, func, reloc)?;
        let symbol = symbol_index(&mut symbols, &name, kind);
        relocations.push(RelocationRecord {
            section: 0,
            offset: u64::from(reloc.offset),
            symbol,
            kind: reloc_kind(reloc.kind)?,
            addend: reloc.addend,
        });
    }
    append_allocation_relocations(body, &mut symbols, &mut relocations)?;
    if let Some((locs, address)) = debug {
        sections.extend(crate::lines::sections(body, locs, compiled, address)?);
    }
    Ok(CodeRecord::new(sections, symbols, relocations))
}

fn append_allocations(
    body: &Body,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
) -> Lowered<()> {
    for (index, allocation) in body.allocations.iter().enumerate() {
        let section_index = sections.len();
        sections.push(allocation_section(allocation, index));
        let block = u32::try_from(index).map_err(|_| unsupported())?;
        symbols.push(SymbolRecord {
            name: alloc_symbol_name(block),
            kind: SymbolKind::Data,
            linkage: SymbolLinkage::Local,
            section: Some(section_index),
            offset: 0,
            size: allocation.bytes.len() as u64,
        });
    }
    Ok(())
}

fn allocation_section(allocation: &Allocation, index: usize) -> SectionRecord {
    let (kind, prefix) = if allocation.mutable {
        (SectionKind::Data, ".data.crabinary")
    } else if allocation.relocations.is_empty() {
        (SectionKind::ReadOnlyData, ".rodata.crabinary")
    } else {
        (SectionKind::ReadOnlyDataWithRel, ".rodata.crabinary")
    };
    SectionRecord {
        name: format!("{prefix}.{index}"),
        kind,
        align: allocation.align.max(1),
        bytes: allocation.bytes.clone(),
    }
}

fn append_allocation_relocations(
    body: &Body,
    symbols: &mut Vec<SymbolRecord>,
    relocations: &mut Vec<RelocationRecord>,
) -> Lowered<()> {
    for (index, allocation) in body.allocations.iter().enumerate() {
        let section = index.checked_add(1).ok_or_else(unsupported)?;
        for reloc in &allocation.relocations {
            let (name, kind) = data_target(body, reloc.target)?;
            let symbol = symbol_index(symbols, &name, kind);
            relocations.push(RelocationRecord {
                section,
                offset: reloc.offset,
                symbol,
                kind: RelocKind::Abs8,
                addend: reloc.addend,
            });
        }
    }
    Ok(())
}

fn data_target(body: &Body, target: DataTarget) -> Lowered<(String, SymbolKind)> {
    match target {
        DataTarget::Alloc(alloc) => Ok((alloc_symbol_name(alloc.0), SymbolKind::Data)),
        DataTarget::Symbol(symbol) => {
            let symbol = body.symbol_ref(symbol).ok_or_else(unsupported)?;
            Ok((symbol.name.clone(), record_symbol_kind(symbol.kind)?))
        }
    }
}

fn reference_target(body: &Body, index: u32) -> Lowered<(String, SymbolKind)> {
    let symbol = body.symbol_ref(SymbolId(index)).ok_or_else(unsupported)?;
    Ok((symbol.name.clone(), record_symbol_kind(symbol.kind)?))
}

fn record_symbol_kind(kind: BodySymbolKind) -> Lowered<SymbolKind> {
    match kind {
        BodySymbolKind::Function => Ok(SymbolKind::Function),
        BodySymbolKind::Data => Ok(SymbolKind::Data),
        BodySymbolKind::ThreadLocal => Err(unsupported()),
    }
}

fn referenced_symbol(
    body: &Body,
    func: &Function,
    reloc: &MachReloc,
) -> Lowered<(String, SymbolKind)> {
    let RelocTarget::ExternalName(ExternalName::User(reference)) = &reloc.target else {
        return Err(unsupported());
    };
    let name = func
        .params
        .user_named_funcs()
        .get(*reference)
        .ok_or_else(unsupported)?;
    match name.namespace {
        0 => reference_target(body, name.index),
        1 => Ok((alloc_symbol_name(name.index), SymbolKind::Data)),
        _ => Err(unsupported()),
    }
}

fn symbol_index(symbols: &mut Vec<SymbolRecord>, name: &str, kind: SymbolKind) -> usize {
    if let Some(index) = symbols.iter().position(|symbol| symbol.name == name) {
        return index;
    }
    symbols.push(SymbolRecord {
        name: name.to_string(),
        kind,
        linkage: SymbolLinkage::Import,
        section: None,
        offset: 0,
        size: 0,
    });
    symbols.len() - 1
}

fn section_name(body: &Body, default_name: &str) -> String {
    body.section
        .clone()
        .unwrap_or_else(|| default_name.to_string())
}

fn defined_symbol(
    body: &Body,
    kind: SymbolKind,
    section: usize,
    size: usize,
) -> Lowered<SymbolRecord> {
    Ok(SymbolRecord {
        name: body.symbol.clone(),
        kind,
        linkage: linkage_of(body),
        section: Some(section),
        offset: 0,
        size: u64::try_from(size).map_err(|_| unsupported())?,
    })
}

fn reloc_kind(reloc: Reloc) -> Lowered<RelocKind> {
    Ok(match reloc {
        Reloc::Abs4 => RelocKind::Abs4,
        Reloc::Abs8 => RelocKind::Abs8,
        Reloc::X86PCRel4 => RelocKind::PcRel4,
        Reloc::X86CallPCRel4 => RelocKind::CallPcRel4,
        Reloc::X86CallPLTRel4 => RelocKind::CallPltPcRel4,
        Reloc::X86GOTPCRel4 => RelocKind::GotPcRel4,
        _ => return Err(unsupported()),
    })
}
