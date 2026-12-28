//! The code record of one instance: its section, symbols and relocations.

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::ir::{ExternalName, Function, KnownSymbol};
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::{CompiledCode, MachReloc, RelocTarget};
use instance::body::{Body, StaticData, SymbolId, SymbolKind as BodySymbolKind};
use instance::constant::AllocId;
use receipt::capability::capability_for_generate_construct;

use super::compiler_rt::{COMPILER_RT_NAMESPACE, compiler_rt_symbol};
use super::debug::{self, DebugUnit};
use super::function::FunctionExtras;
use super::terminator::{append_thunks, libcall_name};
use super::{ALLOCATION_NAMESPACE, Lowered, unsupported, unwind};
use crate::variadic::THUNK_NAMESPACE;
mod allocations;
mod symbols;

pub(in crate::lower) use symbols::imported_symbol_index;

use crate::record::{
    CodeRecord, ObjectFormat, RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind,
    SymbolLinkage, SymbolRecord,
};

pub(super) const TEXT_ALIGN: u64 = 16;

/// The code record of a static body from its allocation.
///
/// ELF x86-64/`AArch64`, Mach-O x86-64/`AArch64` and x86-64 COFF
/// thread-local statics use initialized TLS data; other thread-local target
/// formats are outside this lowering slice.
pub(super) fn static_record(
    body: &Body,
    data: StaticData,
    format: ObjectFormat,
) -> Lowered<CodeRecord> {
    check_tls_static_target(body, data, format)?;
    let memory = body.allocation(data.alloc).ok_or_else(unsupported)?;
    let (kind, default_name) = static_section_shape(data.thread_local, memory, format);
    let section = SectionRecord {
        name: section_name(body, default_name, format)?,
        kind,
        align: memory.align.max(1),
        bytes: memory.bytes.clone(),
    };
    let mut sections = vec![section];
    let mut symbols = vec![symbols::defined_symbol(
        body,
        static_symbol_kind(data.thread_local),
        &sections[0],
    )?];
    let mut allocation_symbols = vec![(data.alloc, 0)];
    let relocations = allocations::static_relocations(
        body,
        memory,
        &mut sections,
        &mut symbols,
        &mut allocation_symbols,
        data.thread_local.then_some(data.alloc),
        format,
    )?;
    Ok(CodeRecord::new(format, sections, symbols, relocations))
}

fn check_tls_static_target(body: &Body, data: StaticData, format: ObjectFormat) -> Lowered<()> {
    if data.thread_local && (!format.supports_tls() || body.section.is_some()) {
        return Err(capability_for_generate_construct("thread-local"));
    }
    Ok(())
}

fn static_section_shape(
    thread_local: bool,
    memory: &instance::constant::Allocation,
    format: ObjectFormat,
) -> (SectionKind, &'static str) {
    let relocated = !memory.relocations.is_empty();
    if thread_local {
        let name = match format.binary_format() {
            object::BinaryFormat::Coff => ".tls$",
            _ => ".tdata",
        };
        return (SectionKind::Tls, name);
    }
    if memory.mutable {
        return (SectionKind::Data, ".data");
    }
    if relocated {
        let name = match format.binary_format() {
            object::BinaryFormat::Coff => ".rdata",
            _ => ".data.rel.ro",
        };
        return (SectionKind::ReadOnlyDataWithRel, name);
    }
    (SectionKind::ReadOnlyData, immutable_data_name(format))
}

fn static_symbol_kind(thread_local: bool) -> SymbolKind {
    if thread_local {
        SymbolKind::Tls
    } else {
        SymbolKind::Data
    }
}

fn immutable_data_name(format: ObjectFormat) -> &'static str {
    match format.binary_format() {
        object::BinaryFormat::Coff => ".rdata",
        _ => ".rodata",
    }
}

/// The code record of a compiled function.
pub(super) fn function_record(
    body: &Body,
    func: &Function,
    compiled: &CompiledCode,
    format: ObjectFormat,
    (extras, unwind_isa, group): (
        &FunctionExtras,
        Option<&dyn TargetIsa>,
        Option<&mut DebugUnit>,
    ),
) -> Lowered<CodeRecord> {
    let section = SectionRecord {
        name: section_name(body, ".text", format)?,
        kind: SectionKind::Text,
        align: TEXT_ALIGN,
        bytes: compiled.code_buffer().to_vec(),
    };
    let mut sections = vec![section];
    let mut symbols = vec![symbols::defined_symbol(
        body,
        SymbolKind::Function,
        &sections[0],
    )?];
    let mut relocations = Vec::new();
    let mut references = References {
        body,
        func,
        format,
        allocations: Vec::new(),
        thunks: append_thunks(
            body,
            &extras.thunks,
            (&mut sections, &mut symbols, &mut relocations),
        )?,
    };
    append_relocations(
        &mut references,
        compiled,
        (&mut sections, &mut symbols, &mut relocations),
    )?;
    if let Some(isa) = unwind_isa {
        unwind::append_function_unwind(
            isa,
            compiled,
            &mut sections,
            &mut symbols,
            &mut relocations,
        )?;
    }
    if let Some(locs) = &extras.debug {
        debug::append_function_debug(
            body,
            func,
            compiled,
            locs,
            group,
            (&mut sections, &mut symbols, &mut relocations),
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

struct References<'a> {
    body: &'a Body,
    func: &'a Function,
    format: ObjectFormat,
    allocations: Vec<(AllocId, usize)>,
    thunks: Vec<usize>,
}

fn append_relocations(
    references: &mut References<'_>,
    compiled: &CompiledCode,
    (sections, symbols, relocations): (
        &mut Vec<SectionRecord>,
        &mut Vec<SymbolRecord>,
        &mut Vec<RelocationRecord>,
    ),
) -> Lowered<()> {
    for reloc in compiled.buffer.relocs() {
        let (symbol, mut nested) = referenced_symbol_index(references, reloc, sections, symbols)?;
        relocations.append(&mut nested);
        relocations.push(RelocationRecord {
            section: 0,
            offset: u64::from(reloc.offset),
            symbol,
            kind: reloc_kind(reloc.kind)?,
            addend: reloc.addend,
        });
    }
    Ok(())
}

fn referenced_symbol_index(
    refs: &mut References<'_>,
    reloc: &MachReloc,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
) -> Lowered<(usize, Vec<RelocationRecord>)> {
    if let Some(index) = special_symbol_index(reloc, symbols)? {
        return Ok((index, Vec::new()));
    }
    let RelocTarget::ExternalName(ExternalName::User(reference)) = &reloc.target else {
        return Err(unsupported());
    };
    let name = refs
        .func
        .params
        .user_named_funcs()
        .get(*reference)
        .ok_or_else(unsupported)?;
    if name.namespace == ALLOCATION_NAMESPACE {
        return allocations::allocation_symbol_index(
            refs.body,
            AllocId(name.index),
            sections,
            symbols,
            &mut refs.allocations,
            None,
            refs.format,
        );
    }
    let index = named_symbol(refs, symbols, (name.namespace, name.index), reloc.kind)?;
    Ok((index, Vec::new()))
}

fn named_symbol(
    refs: &References<'_>,
    symbols: &mut Vec<SymbolRecord>,
    (namespace, index): (u32, u32),
    kind: Reloc,
) -> Lowered<usize> {
    match namespace {
        COMPILER_RT_NAMESPACE => {
            symbol_index(symbols, compiler_rt_symbol(index).ok_or_else(unsupported)?)
        }
        THUNK_NAMESPACE => usize::try_from(index)
            .ok()
            .and_then(|i| refs.thunks.get(i))
            .copied()
            .ok_or_else(unsupported),
        0 => {
            let symbol = refs
                .body
                .symbol_ref(SymbolId(index))
                .ok_or_else(unsupported)?;
            if kind == Reloc::ElfX86_64TlsGd && symbol.kind == BodySymbolKind::ThreadLocal {
                return symbols::intern_symbol(refs.body, symbols, symbol, SymbolKind::Tls);
            }
            imported_symbol_index(refs.body, symbols, symbol)
        }
        _ => Err(unsupported()),
    }
}

fn special_symbol_index(
    reloc: &MachReloc,
    symbols: &mut Vec<SymbolRecord>,
) -> Lowered<Option<usize>> {
    match &reloc.target {
        RelocTarget::ExternalName(ExternalName::LibCall(call)) => {
            symbol_index(symbols, libcall_name(*call)?).map(Some)
        }
        RelocTarget::ExternalName(ExternalName::KnownSymbol(KnownSymbol::CoffTlsIndex)) => {
            data_symbol_index(symbols, "_tls_index").map(Some)
        }
        _ => Ok(None),
    }
}

/// The index of the symbol with this name, adding an import when it is new.
pub(super) fn symbol_index(symbols: &mut Vec<SymbolRecord>, name: &str) -> Lowered<usize> {
    named_import_symbol_index(symbols, name, SymbolKind::Function)
}

fn data_symbol_index(symbols: &mut Vec<SymbolRecord>, name: &str) -> Lowered<usize> {
    named_import_symbol_index(symbols, name, SymbolKind::Data)
}

fn named_import_symbol_index(
    symbols: &mut Vec<SymbolRecord>,
    name: &str,
    kind: SymbolKind,
) -> Lowered<usize> {
    if let Some(index) = symbols.iter().position(|symbol| symbol.name == name) {
        let existing = &symbols[index];
        if existing.linkage == SymbolLinkage::Import && existing.kind == kind {
            return Ok(index);
        }
        return Err(unsupported());
    }
    symbols.push(SymbolRecord {
        name: name.to_string(),
        kind,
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
        _ => aarch64_tls_reloc_kind(reloc),
    }
}

fn aarch64_tls_reloc_kind(reloc: Reloc) -> Option<RelocKind> {
    match reloc {
        Reloc::Aarch64TlsDescAdrPage21 => Some(RelocKind::Aarch64TlsDescAdrPage21),
        Reloc::Aarch64TlsDescLd64Lo12 => Some(RelocKind::Aarch64TlsDescLd64Lo12),
        Reloc::Aarch64TlsDescAddLo12 => Some(RelocKind::Aarch64TlsDescAddLo12),
        Reloc::Aarch64TlsDescCall => Some(RelocKind::Aarch64TlsDescCall),
        Reloc::MachOAarch64TlsAdrPage21 => Some(RelocKind::MachOAarch64TlsAdrPage21),
        Reloc::MachOAarch64TlsAdrPageOff12 => Some(RelocKind::MachOAarch64TlsAdrPageOff12),
        _ => None,
    }
}

fn x86_reloc_kind(reloc: Reloc) -> Option<RelocKind> {
    match reloc {
        Reloc::X86PCRel4 => Some(RelocKind::PcRel4),
        Reloc::X86CallPCRel4 => Some(RelocKind::CallPcRel4),
        Reloc::X86CallPLTRel4 => Some(RelocKind::CallPltPcRel4),
        Reloc::X86GOTPCRel4 => Some(RelocKind::GotPcRel4),
        Reloc::ElfX86_64TlsGd => Some(RelocKind::X86ElfTlsGd),
        Reloc::MachOX86_64Tlv => Some(RelocKind::MachOX86_64Tlv),
        Reloc::X86SecRel => Some(RelocKind::SecRel4),
        _ => None,
    }
}
