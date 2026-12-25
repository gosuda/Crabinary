//! The code record of one instance: its section, symbols and relocations.

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::ir::{ExternalName, Function};
use cranelift_codegen::{CompiledCode, MachReloc, RelocTarget};
use instance::body::{
    Body, Linkage, StaticData, Symbol, SymbolId, SymbolKind as BodySymbolKind, Visibility,
};
use instance::constant::{AllocId, RelocTarget as ConstantRelocTarget};
use receipt::capability::capability_for_generate_construct;

use super::compiler_rt::{COMPILER_RT_NAMESPACE, compiler_rt_symbol};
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
/// Relocations into relocated allocations and thread-local statics have no lowering yet.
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
    let mut allocation_symbols = Vec::new();
    let relocations = static_relocations(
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

fn static_relocations(
    body: &Body,
    memory: &instance::constant::Allocation,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    allocation_symbols: &mut Vec<(AllocId, usize)>,
    format: ObjectFormat,
) -> Lowered<Vec<RelocationRecord>> {
    memory
        .relocations
        .iter()
        .map(|relocation| {
            static_relocation(
                body,
                relocation,
                sections,
                symbols,
                allocation_symbols,
                format,
            )
        })
        .collect()
}

fn static_relocation(
    body: &Body,
    relocation: &instance::constant::Relocation,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    allocation_symbols: &mut Vec<(AllocId, usize)>,
    format: ObjectFormat,
) -> Lowered<RelocationRecord> {
    let symbol = match relocation.target {
        ConstantRelocTarget::Symbol(id) => {
            let referenced = body.symbol_ref(id).ok_or_else(unsupported)?;
            imported_symbol_index(symbols, referenced)?
        }
        ConstantRelocTarget::Alloc(id) => {
            allocation_symbol_index(body, id, sections, symbols, allocation_symbols, format)?
        }
    };
    Ok(RelocationRecord {
        section: 0,
        offset: relocation.offset,
        symbol,
        kind: RelocKind::Abs8,
        addend: relocation.addend,
    })
}

fn allocation_symbol_index(
    body: &Body,
    id: AllocId,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    allocation_symbols: &mut Vec<(AllocId, usize)>,
    format: ObjectFormat,
) -> Lowered<usize> {
    if let Some((_, index)) = allocation_symbols
        .iter()
        .find(|(allocation, _)| *allocation == id)
    {
        return Ok(*index);
    }
    let memory = body.allocation(id).ok_or_else(unsupported)?;
    if !memory.relocations.is_empty() {
        return Err(unsupported());
    }
    let kind = if memory.mutable {
        SectionKind::Data
    } else {
        SectionKind::ReadOnlyData
    };
    let name = if memory.mutable {
        ".data"
    } else {
        immutable_data_name(format)
    };
    sections.push(SectionRecord {
        name: name.to_owned(),
        kind,
        align: memory.align.max(1),
        bytes: memory.bytes.clone(),
    });
    let section = sections.len() - 1;
    symbols.push(SymbolRecord {
        name: format!("crab.alloc.{}", id.0),
        kind: SymbolKind::Data,
        linkage: SymbolLinkage::Local,
        section: Some(section),
        offset: 0,
        size: u64::try_from(memory.bytes.len()).map_err(|_| unsupported())?,
    });
    let index = symbols.len() - 1;
    allocation_symbols.push((id, index));
    Ok(index)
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
        let symbol = symbol_index(&mut symbols, &name);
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

/// The body or compiler-runtime symbol that a relocation names.
fn referenced_name(body: &Body, func: &Function, reloc: &MachReloc) -> Lowered<String> {
    let RelocTarget::ExternalName(ExternalName::User(reference)) = &reloc.target else {
        return Err(unsupported());
    };
    let name = func
        .params
        .user_named_funcs()
        .get(*reference)
        .ok_or_else(unsupported)?;
    if name.namespace == COMPILER_RT_NAMESPACE {
        return compiler_rt_symbol(name.index)
            .map(str::to_owned)
            .ok_or_else(unsupported);
    }
    if name.namespace != 0 {
        return Err(unsupported());
    }
    let symbol = body
        .symbol_ref(SymbolId(name.index))
        .ok_or_else(unsupported)?;
    Ok(symbol.name.clone())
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
