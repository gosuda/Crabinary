//! The code record of one instance: its section, symbols and relocations.

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::ir::{ExternalName, Function};
use cranelift_codegen::{CompiledCode, MachReloc, RelocTarget};
use instance::body::{
    Body, Linkage, StaticData, Symbol, SymbolId, SymbolKind as BodySymbolKind, Visibility,
};
use instance::constant::RelocTarget as ConstantRelocTarget;
use receipt::capability::capability_for_generate_construct;

use super::{Lowered, unsupported};
use crate::record::{
    CodeRecord, ObjectFormat, RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind,
    SymbolLinkage, SymbolRecord,
};

const TEXT_ALIGN: u64 = 16;

/// The record linkage of the defined symbol.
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

/// The code record of a static body from its allocation.
///
/// Relocations into other allocations and thread-local statics have no lowering yet.
pub(super) fn static_record(
    body: &Body,
    data: StaticData,
    format: ObjectFormat,
) -> Lowered<CodeRecord> {
    if data.thread_local {
        return Err(capability_for_generate_construct("thread-local"));
    }
    let memory = body.allocation(data.alloc).ok_or_else(unsupported)?;
    let relocated = !memory.relocations.is_empty();
    let (kind, default_name) = if memory.mutable {
        (SectionKind::Data, ".data")
    } else if relocated {
        let name = match format.binary_format() {
            object::BinaryFormat::Coff => ".rdata",
            _ => ".data.rel.ro",
        };
        (SectionKind::ReadOnlyDataWithRel, name)
    } else {
        (SectionKind::ReadOnlyData, ".rodata")
    };
    let section = SectionRecord {
        name: section_name(body, default_name, format)?,
        kind,
        align: memory.align.max(1),
        bytes: memory.bytes.clone(),
    };
    let mut symbols = vec![defined_symbol(body, SymbolKind::Data, &section)?];
    let relocations = static_relocations(body, memory, &mut symbols)?;
    Ok(CodeRecord::new(format, vec![section], symbols, relocations))
}

fn static_relocations(
    body: &Body,
    memory: &instance::constant::Allocation,
    symbols: &mut Vec<SymbolRecord>,
) -> Lowered<Vec<RelocationRecord>> {
    memory
        .relocations
        .iter()
        .map(|relocation| static_relocation(body, relocation, symbols))
        .collect()
}

fn static_relocation(
    body: &Body,
    relocation: &instance::constant::Relocation,
    symbols: &mut Vec<SymbolRecord>,
) -> Lowered<RelocationRecord> {
    let ConstantRelocTarget::Symbol(id) = relocation.target else {
        return Err(unsupported());
    };
    let referenced = body.symbol_ref(id).ok_or_else(unsupported)?;
    let symbol = imported_symbol_index(symbols, referenced)?;
    Ok(RelocationRecord {
        section: 0,
        offset: relocation.offset,
        symbol,
        kind: RelocKind::Abs8,
        addend: relocation.addend,
    })
}

fn imported_symbol_index(symbols: &mut Vec<SymbolRecord>, referenced: &Symbol) -> Lowered<usize> {
    if let Some(index) = symbols
        .iter()
        .position(|symbol| symbol.name == referenced.name)
    {
        return Ok(index);
    }
    let kind = match referenced.kind {
        BodySymbolKind::Function => SymbolKind::Function,
        BodySymbolKind::Data => SymbolKind::Data,
        BodySymbolKind::ThreadLocal => return Err(unsupported()),
    };
    symbols.push(SymbolRecord {
        name: referenced.name.clone(),
        kind,
        linkage: SymbolLinkage::Import,
        section: None,
        offset: 0,
        size: 0,
    });
    Ok(symbols.len() - 1)
}

/// The code record of a compiled function.
pub(super) fn function_record(
    body: &Body,
    func: &Function,
    compiled: &CompiledCode,
    format: ObjectFormat,
) -> Lowered<CodeRecord> {
    let section = SectionRecord {
        name: section_name(body, ".text", format)?,
        kind: SectionKind::Text,
        align: TEXT_ALIGN,
        bytes: compiled.code_buffer().to_vec(),
    };
    let mut symbols = vec![defined_symbol(body, SymbolKind::Function, &section)?];
    let mut relocations = Vec::new();
    for reloc in compiled.buffer.relocs() {
        let name = referenced_name(body, func, reloc)?;
        let symbol = symbol_index(&mut symbols, name);
        relocations.push(RelocationRecord {
            section: 0,
            offset: u64::from(reloc.offset),
            symbol,
            kind: reloc_kind(reloc.kind)?,
            addend: reloc.addend,
        });
    }
    Ok(CodeRecord::new(format, vec![section], symbols, relocations))
}

fn section_name(body: &Body, default_name: &str, format: ObjectFormat) -> Lowered<String> {
    if body.section.is_some() && format.is_macho() {
        return Err(unsupported());
    }
    Ok(body
        .section
        .clone()
        .unwrap_or_else(|| default_name.to_string()))
}

fn defined_symbol(body: &Body, kind: SymbolKind, section: &SectionRecord) -> Lowered<SymbolRecord> {
    Ok(SymbolRecord {
        name: body.symbol.clone(),
        kind,
        linkage: linkage_of(body),
        section: Some(0),
        offset: 0,
        size: u64::try_from(section.bytes.len()).map_err(|_| unsupported())?,
    })
}

/// The body symbol that a relocation names; library calls have no lowering.
fn referenced_name<'a>(body: &'a Body, func: &Function, reloc: &MachReloc) -> Lowered<&'a str> {
    let RelocTarget::ExternalName(ExternalName::User(reference)) = &reloc.target else {
        return Err(unsupported());
    };
    let name = func
        .params
        .user_named_funcs()
        .get(*reference)
        .ok_or_else(unsupported)?;
    let symbol = body
        .symbol_ref(SymbolId(name.index))
        .ok_or_else(unsupported)?;
    Ok(&symbol.name)
}

/// The index of the symbol with this name, adding an import when it is new.
fn symbol_index(symbols: &mut Vec<SymbolRecord>, name: &str) -> usize {
    if let Some(index) = symbols.iter().position(|symbol| symbol.name == name) {
        return index;
    }
    symbols.push(SymbolRecord {
        name: name.to_string(),
        kind: SymbolKind::Function,
        linkage: SymbolLinkage::Import,
        section: None,
        offset: 0,
        size: 0,
    });
    symbols.len() - 1
}

fn reloc_kind(reloc: Reloc) -> Lowered<RelocKind> {
    common_reloc_kind(reloc)
        .or_else(|| aarch64_reloc_kind(reloc))
        .or_else(|| x86_reloc_kind(reloc))
        .ok_or_else(unsupported)
}

fn common_reloc_kind(reloc: Reloc) -> Option<RelocKind> {
    match reloc {
        Reloc::Abs4 => Some(RelocKind::Abs4),
        Reloc::Abs8 => Some(RelocKind::Abs8),
        _ => None,
    }
}

fn aarch64_reloc_kind(reloc: Reloc) -> Option<RelocKind> {
    match reloc {
        Reloc::Arm64Call => Some(RelocKind::Aarch64Call),
        Reloc::Aarch64AdrGotPage21 => Some(RelocKind::Aarch64AdrGotPage21),
        Reloc::Aarch64Ld64GotLo12Nc => Some(RelocKind::Aarch64Ld64GotLo12Nc),
        _ => None,
    }
}

fn x86_reloc_kind(reloc: Reloc) -> Option<RelocKind> {
    match reloc {
        Reloc::X86PCRel4 => Some(RelocKind::PcRel4),
        Reloc::X86CallPCRel4 => Some(RelocKind::CallPcRel4),
        Reloc::X86CallPLTRel4 => Some(RelocKind::CallPltPcRel4),
        Reloc::X86GOTPCRel4 => Some(RelocKind::GotPcRel4),
        _ => None,
    }
}
