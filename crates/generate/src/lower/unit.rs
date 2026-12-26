//! The code record of one instance: code, data, symbols, relocations,
//! unwind rows and line rows.

use cranelift_codegen::binemit::Reloc;
use cranelift_codegen::ir::{ExternalName, Function as IrFunction};
use cranelift_codegen::isa::TargetIsa;
use cranelift_codegen::{CompiledCode, MachReloc, RelocTarget};
use instance::body::{
    Body, Linkage, StaticData, SymbolId, SymbolKind as BodySymbolKind, Visibility,
};
use instance::constant::{AllocId, Allocation, RelocTarget as DataTarget};
use instance::mir::SourceLoc;
use receipt::capability::capability_for_generate_construct;

use super::{Lowered, construct, unsupported};
use crate::lines::CodeSection;
use crate::object::ObjectBuilder;
use crate::record::{
    CodeRecord, RelocKind, RelocationRecord, SectionKind, SymbolKind, SymbolLinkage, SymbolRecord,
};
use crate::variadic::ThunkCallee;

const TEXT_ALIGN: u64 = 16;

/// A compiled function and the context that names its relocations.
pub(super) struct Function<'a> {
    pub(super) body: &'a Body,
    pub(super) func: &'a IrFunction,
    pub(super) compiled: &'a CompiledCode,
    pub(super) imports: &'a super::Imports,
    pub(super) lines: Option<&'a [SourceLoc]>,
}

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

fn section_name(body: &Body, default_name: &str) -> String {
    body.section
        .clone()
        .unwrap_or_else(|| default_name.to_string())
}

fn define(object: &mut ObjectBuilder, body: &Body, kind: SymbolKind, section: usize) {
    let size = object.section_size(section);
    object.symbol(SymbolRecord {
        name: body.symbol.clone(),
        kind,
        linkage: linkage_of(body),
        section: Some(section),
        offset: 0,
        size,
    });
}

/// The symbol index of each allocation of a body.
struct Data<'a> {
    body: &'a Body,
    symbols: Vec<usize>,
    /// The symbol index of each variadic thunk of the function.
    thunks: Vec<usize>,
}

/// Adds every allocation as a local object; `own` is the allocation that the
/// static item itself names.
fn allocations<'a>(
    object: &mut ObjectBuilder,
    body: &'a Body,
    own: Option<(AllocId, usize)>,
) -> Lowered<Data<'a>> {
    let mut data = Data {
        body,
        symbols: Vec::with_capacity(body.allocations.len()),
        thunks: Vec::new(),
    };
    let mut sections = Vec::with_capacity(body.allocations.len());
    for (index, allocation) in (0..).zip(&body.allocations) {
        if let Some((alloc, symbol)) = own
            && alloc.0 == index
        {
            data.symbols.push(symbol);
            sections.push(None);
            continue;
        }
        let (section, symbol) = allocation_section(object, allocation, index);
        data.symbols.push(symbol);
        sections.push(Some(section));
    }
    for (allocation, section) in body.allocations.iter().zip(sections) {
        if let Some(section) = section {
            data.relocations(object, allocation, section)?;
        }
    }
    Ok(data)
}

fn allocation_section(
    object: &mut ObjectBuilder,
    allocation: &Allocation,
    index: u32,
) -> (usize, usize) {
    let (kind, prefix) = if allocation.mutable {
        (SectionKind::Data, ".data.crabinary")
    } else if allocation.relocations.is_empty() {
        (SectionKind::ReadOnlyData, ".rodata.crabinary")
    } else {
        (SectionKind::ReadOnlyDataWithRel, ".data.rel.ro.crabinary")
    };
    let section = object.section(
        format!("{prefix}.{index}"),
        kind,
        allocation.align.max(1),
        allocation.bytes.clone(),
    );
    let symbol = object.symbol(SymbolRecord {
        name: format!(".Lcrabinary_alloc_{index}"),
        kind: SymbolKind::Data,
        linkage: SymbolLinkage::Local,
        section: Some(section),
        offset: 0,
        size: allocation.bytes.len() as u64,
    });
    (section, symbol)
}

impl Data<'_> {
    fn allocation(&self, id: u32) -> Lowered<usize> {
        usize::try_from(id)
            .ok()
            .and_then(|index| self.symbols.get(index))
            .copied()
            .ok_or_else(unsupported)
    }

    fn symbol(&self, object: &mut ObjectBuilder, id: SymbolId) -> Lowered<usize> {
        let symbol = self.body.symbol_ref(id).ok_or_else(unsupported)?;
        let kind = match symbol.kind {
            BodySymbolKind::Function => SymbolKind::Function,
            BodySymbolKind::Data => SymbolKind::Data,
            BodySymbolKind::ThreadLocal => SymbolKind::Tls,
        };
        let linkage = if symbol.weak {
            SymbolLinkage::Weak
        } else {
            SymbolLinkage::Import
        };
        Ok(object.import(&symbol.name, kind, linkage))
    }

    fn relocations(
        &self,
        object: &mut ObjectBuilder,
        allocation: &Allocation,
        section: usize,
    ) -> Lowered<()> {
        for relocation in &allocation.relocations {
            let symbol = match relocation.target {
                DataTarget::Alloc(alloc) => self.allocation(alloc.0)?,
                DataTarget::Symbol(symbol) => self.symbol(object, symbol)?,
            };
            object.relocate(RelocationRecord {
                section,
                offset: relocation.offset,
                symbol,
                kind: RelocKind::Abs8,
                addend: relocation.addend,
            });
        }
        Ok(())
    }
}

pub(super) fn static_record(body: &Body, data: StaticData) -> Lowered<CodeRecord> {
    let memory = body.allocation(data.alloc).ok_or_else(unsupported)?;
    let relocated = !memory.relocations.is_empty();
    let (kind, default_name, symbol_kind) = match (data.thread_local, memory.mutable) {
        (true, _) => (SectionKind::ThreadData, ".tdata", SymbolKind::Tls),
        (false, true) => (SectionKind::Data, ".data", SymbolKind::Data),
        (false, false) if relocated => (
            SectionKind::ReadOnlyDataWithRel,
            ".data.rel.ro",
            SymbolKind::Data,
        ),
        (false, false) => (SectionKind::ReadOnlyData, ".rodata", SymbolKind::Data),
    };
    let mut object = ObjectBuilder::default();
    let section = object.section(
        section_name(body, default_name),
        kind,
        memory.align.max(1),
        memory.bytes.clone(),
    );
    let symbol = object.symbol(SymbolRecord {
        name: body.symbol.clone(),
        kind: symbol_kind,
        linkage: linkage_of(body),
        section: Some(section),
        offset: 0,
        size: memory.bytes.len() as u64,
    });
    let others = allocations(&mut object, body, Some((data.alloc, symbol)))?;
    others.relocations(&mut object, memory, section)?;
    Ok(object.finish())
}

pub(super) fn function_record(function: &Function<'_>, isa: &dyn TargetIsa) -> Lowered<CodeRecord> {
    functions_record(std::slice::from_ref(function), isa)
}

pub(super) fn functions_record(
    functions: &[Function<'_>],
    isa: &dyn TargetIsa,
) -> Lowered<CodeRecord> {
    if functions.is_empty() {
        return Err(unsupported());
    }
    let mut object = ObjectBuilder::default();
    let mut line_sections = Vec::with_capacity(functions.len());
    for (index, function) in functions.iter().enumerate() {
        let body = function.body;
        let compiled = function.compiled;
        let text = object.section(
            section_name(body, ".text"),
            SectionKind::Text,
            TEXT_ALIGN,
            compiled.code_buffer().to_vec(),
        );
        define(&mut object, body, SymbolKind::Function, text);
        let label_name = if functions.len() == 1 {
            ".Lcrabinary_func".to_owned()
        } else {
            format!(".Lcrabinary_func_{index}")
        };
        let label = object.label(label_name.clone(), text);
        let data = function_data(&mut object, function, &label_name)?;
        relocate_all(&mut object, function, &data, text)?;
        crate::unwind::append(&mut object, isa, compiled, label)?;
        if let Some(srclocs) = function.lines {
            line_sections.push(CodeSection {
                body,
                srclocs,
                compiled,
                function: label,
            });
        }
    }
    crate::lines::append(&mut object, &line_sections)?;
    Ok(object.finish())
}

/// The allocations and variadic thunks of one function.
fn function_data<'a>(
    object: &mut ObjectBuilder,
    function: &Function<'a>,
    prefix: &str,
) -> Lowered<Data<'a>> {
    let mut data = allocations(object, function.body, None)?;
    data.thunks = thunks(object, function, &data, prefix)?;
    Ok(data)
}

/// Adds each variadic thunk as local code. A direct thunk jumps to its
/// callee through the procedure linkage table.
fn thunks(
    object: &mut ObjectBuilder,
    function: &Function<'_>,
    data: &Data<'_>,
    prefix: &str,
) -> Lowered<Vec<usize>> {
    let mut symbols = Vec::with_capacity(function.imports.thunks.len());
    for (index, thunk) in function.imports.thunks.iter().enumerate() {
        let code = thunk.code();
        let size = code.len() as u64;
        let section = object.section(
            ".text.variadic".to_owned(),
            SectionKind::Text,
            TEXT_ALIGN,
            code,
        );
        if let ThunkCallee::Symbol(callee) = thunk.callee {
            let symbol = data.symbol(object, SymbolId(callee))?;
            object.relocate(RelocationRecord {
                section,
                offset: size - 4,
                symbol,
                kind: RelocKind::CallPltPcRel4,
                addend: -4,
            });
        }
        symbols.push(object.symbol(SymbolRecord {
            name: format!("{prefix}.variadic_{index}"),
            kind: SymbolKind::Function,
            linkage: SymbolLinkage::Local,
            section: Some(section),
            offset: 0,
            size,
        }));
    }
    Ok(symbols)
}

fn relocate_all(
    object: &mut ObjectBuilder,
    function: &Function<'_>,
    data: &Data<'_>,
    text: usize,
) -> Lowered<()> {
    for reloc in function.compiled.buffer.relocs() {
        let (symbol, kind) = referenced(object, function, data, reloc)?;
        object.relocate(RelocationRecord {
            section: text,
            offset: u64::from(reloc.offset),
            symbol,
            kind,
            addend: reloc.addend,
        });
    }
    Ok(())
}

fn referenced(
    object: &mut ObjectBuilder,
    function: &Function<'_>,
    data: &Data<'_>,
    reloc: &MachReloc,
) -> Lowered<(usize, RelocKind)> {
    let kind = reloc_kind(reloc.kind)?;
    let RelocTarget::ExternalName(name) = &reloc.target else {
        return Err(unsupported());
    };
    let symbol = match name {
        ExternalName::User(reference) => {
            let name = function
                .func
                .params
                .user_named_funcs()
                .get(*reference)
                .ok_or_else(unsupported)?;
            named(object, function, data, (name.namespace, name.index))?
        }
        ExternalName::LibCall(call) => {
            let name = cranelift_module::default_libcall_names()(*call);
            object.import(&name, SymbolKind::Function, SymbolLinkage::Import)
        }
        _ => return Err(unsupported()),
    };
    Ok((symbol, kind))
}

fn named(
    object: &mut ObjectBuilder,
    function: &Function<'_>,
    data: &Data<'_>,
    (namespace, index): (u32, u32),
) -> Lowered<usize> {
    match namespace {
        0 => data.symbol(object, SymbolId(index)),
        1 => data.allocation(index),
        2 => {
            let name = usize::try_from(index)
                .ok()
                .and_then(|index| function.imports.runtime.get(index))
                .ok_or_else(unsupported)?;
            Ok(object.import(name, SymbolKind::Function, SymbolLinkage::Import))
        }
        4 => usize::try_from(index)
            .ok()
            .and_then(|index| data.thunks.get(index))
            .copied()
            .ok_or_else(unsupported),
        _ => Err(capability_for_generate_construct("unknown")),
    }
}

fn reloc_kind(reloc: Reloc) -> Lowered<RelocKind> {
    Ok(match reloc {
        Reloc::Abs4 => RelocKind::Abs4,
        Reloc::Abs8 => RelocKind::Abs8,
        Reloc::X86PCRel4 => RelocKind::PcRel4,
        Reloc::X86CallPCRel4 => RelocKind::CallPcRel4,
        Reloc::X86CallPLTRel4 => RelocKind::CallPltPcRel4,
        Reloc::X86GOTPCRel4 => RelocKind::GotPcRel4,
        Reloc::ElfX86_64TlsGd => RelocKind::TlsGd,
        _ => return Err(construct("global-access")),
    })
}
