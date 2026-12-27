//! The code record of one instance: its section, symbols and relocations.

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::ir::{ExternalName, Function, LibCall};
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::{CompiledCode, MachReloc, RelocTarget};
use instance::body::{
    Body, Linkage, StaticData, Symbol, SymbolId, SymbolKind as BodySymbolKind, Visibility,
};
use instance::constant::AllocId;
use receipt::capability::capability_for_generate_construct;

use super::compiler_rt::{COMPILER_RT_NAMESPACE, compiler_rt_symbol};
use super::debug::{self, DebugLocs};
use super::{ALLOCATION_NAMESPACE, Lowered, unsupported, unwind};
mod allocations;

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
/// Thread-local statics have no lowering yet.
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
        (SectionKind::ReadOnlyData, immutable_data_name(format))
    };
    let section = SectionRecord {
        name: section_name(body, default_name, format)?,
        kind,
        align: memory.align.max(1),
        bytes: memory.bytes.clone(),
    };
    let mut sections = vec![section];
    let mut symbols = vec![defined_symbol(body, SymbolKind::Data, &sections[0])?];
    let mut allocation_symbols = vec![(data.alloc, 0)];
    let relocations = allocations::static_relocations(
        body,
        memory,
        &mut sections,
        &mut symbols,
        &mut allocation_symbols,
        format,
    )?;
    Ok(CodeRecord::new(format, sections, symbols, relocations))
}

fn immutable_data_name(format: ObjectFormat) -> &'static str {
    match format.binary_format() {
        object::BinaryFormat::Coff => ".rdata",
        _ => ".rodata",
    }
}

fn imported_linkage(weak: bool) -> SymbolLinkage {
    if weak {
        SymbolLinkage::Weak
    } else {
        SymbolLinkage::Import
    }
}

fn imported_symbol_index(
    body: &Body,
    symbols: &mut Vec<SymbolRecord>,
    referenced: &Symbol,
) -> Lowered<usize> {
    let kind = match referenced.kind {
        BodySymbolKind::Function => SymbolKind::Function,
        BodySymbolKind::Data => SymbolKind::Data,
        BodySymbolKind::ThreadLocal => return Err(unsupported()),
    };
    let linkage = imported_linkage(referenced.weak);
    if let Some(index) = symbols
        .iter()
        .position(|symbol| symbol.name == referenced.name)
    {
        let existing = &symbols[index];
        if existing.linkage == linkage && existing.kind == kind {
            return Ok(index);
        }
        if index == 0 && referenced.name == body.symbol && existing.kind == kind {
            return Ok(index);
        }
        return Err(unsupported());
    }
    symbols.push(SymbolRecord {
        name: referenced.name.clone(),
        kind,
        linkage,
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
    debug_locs: Option<&DebugLocs>,
    unwind_isa: Option<&dyn TargetIsa>,
) -> Lowered<CodeRecord> {
    let section = SectionRecord {
        name: section_name(body, ".text", format)?,
        kind: SectionKind::Text,
        align: TEXT_ALIGN,
        bytes: compiled.code_buffer().to_vec(),
    };
    let mut sections = vec![section];
    let mut symbols = vec![defined_symbol(body, SymbolKind::Function, &sections[0])?];
    let mut allocation_symbols = Vec::new();
    let mut relocations = Vec::new();
    for reloc in compiled.buffer.relocs() {
        let (symbol, mut allocation_relocations) = referenced_symbol_index(
            body,
            func,
            reloc,
            &mut sections,
            &mut symbols,
            &mut allocation_symbols,
            format,
        )?;
        relocations.append(&mut allocation_relocations);
        relocations.push(RelocationRecord {
            section: 0,
            offset: u64::from(reloc.offset),
            symbol,
            kind: reloc_kind(reloc.kind)?,
            addend: reloc.addend,
        });
    }
    if let Some(isa) = unwind_isa {
        unwind::append_function_unwind(
            isa,
            compiled,
            &mut sections,
            &mut symbols,
            &mut relocations,
        )?;
    }
    if let Some(locs) = debug_locs {
        debug::append_function_debug(
            body,
            func,
            compiled,
            locs,
            &mut sections,
            &mut symbols,
            &mut relocations,
        )?;
    }
    Ok(CodeRecord::new(format, sections, symbols, relocations))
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

/// The symbol index that a relocation references.
fn referenced_symbol_index(
    body: &Body,
    func: &Function,
    reloc: &MachReloc,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    allocation_symbols: &mut Vec<(AllocId, usize)>,
    format: ObjectFormat,
) -> Lowered<(usize, Vec<RelocationRecord>)> {
    if reloc.target == RelocTarget::ExternalName(ExternalName::LibCall(LibCall::Memcpy)) {
        return symbol_index(symbols, "memcpy").map(|index| (index, Vec::new()));
    }
    let RelocTarget::ExternalName(ExternalName::User(reference)) = &reloc.target else {
        return Err(unsupported());
    };
    let name = func
        .params
        .user_named_funcs()
        .get(*reference)
        .ok_or_else(unsupported)?;
    if name.namespace == COMPILER_RT_NAMESPACE {
        let compiler = compiler_rt_symbol(name.index).ok_or_else(unsupported)?;
        return symbol_index(symbols, compiler).map(|index| (index, Vec::new()));
    }
    if name.namespace == ALLOCATION_NAMESPACE {
        return allocations::allocation_symbol_index(
            body,
            AllocId(name.index),
            sections,
            symbols,
            allocation_symbols,
            format,
        );
    }
    if name.namespace != 0 {
        return Err(unsupported());
    }
    let symbol = body
        .symbol_ref(SymbolId(name.index))
        .ok_or_else(unsupported)?;
    imported_symbol_index(body, symbols, symbol).map(|index| (index, Vec::new()))
}

/// The index of the symbol with this name, adding an import when it is new.
pub(super) fn symbol_index(symbols: &mut Vec<SymbolRecord>, name: &str) -> Lowered<usize> {
    if let Some(index) = symbols.iter().position(|symbol| symbol.name == name) {
        let existing = &symbols[index];
        if existing.linkage == SymbolLinkage::Import && existing.kind == SymbolKind::Function {
            return Ok(index);
        }
        return Err(unsupported());
    }
    symbols.push(SymbolRecord {
        name: name.to_string(),
        kind: SymbolKind::Function,
        linkage: SymbolLinkage::Import,
        section: None,
        offset: 0,
        size: 0,
    });
    Ok(symbols.len() - 1)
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
