//! DWARF v4 `.debug_line` and minimal compilation-unit emission (D19).

use cranelift_codegen::CompiledCode;
use cranelift_codegen::ir::{Function, SourceLoc as IrSourceLoc};
use gimli::write::{
    Address, AttributeValue, DwarfUnit, EndianVec, FileId, LineProgram, LineString, RelocateWriter,
    Relocation as DwarfRelocation, RelocationTarget as DwarfRelocTarget, Sections,
};
use gimli::{Encoding, Format, LineEncoding, LittleEndian, SectionId};
use instance::body::{Body, Code};
use instance::mir::SourceLoc;

use super::{Lowered, unsupported};
use crate::record::{
    RelocKind, RelocationRecord, SectionKind, SectionRecord, SymbolKind, SymbolLinkage,
    SymbolRecord,
};

const MAX_IR_SRCLOC: u32 = 0x7fff_ffff;
const DWARF_SECTIONS: [SectionId; 5] = [
    SectionId::DebugAbbrev,
    SectionId::DebugInfo,
    SectionId::DebugLine,
    SectionId::DebugStr,
    SectionId::DebugLineStr,
];

/// Interned B5 source locations mapped onto 31-bit Cranelift [`IrSourceLoc`] tags.
#[derive(Default)]
pub(super) struct DebugLocs {
    entries: Vec<SourceLoc>,
}

impl DebugLocs {
    pub(super) fn new() -> DebugLocs {
        DebugLocs::default()
    }

    pub(super) fn record(&mut self, loc: SourceLoc) -> Lowered<IrSourceLoc> {
        if let Some(existing) = self.entries.iter().position(|item| *item == loc) {
            let index = u32::try_from(existing).map_err(|_| unsupported())?;
            return Ok(IrSourceLoc::new(index));
        }
        let next = u32::try_from(self.entries.len()).map_err(|_| unsupported())?;
        if next >= MAX_IR_SRCLOC {
            return Err(unsupported());
        }
        self.entries.push(loc);
        Ok(IrSourceLoc::new(next))
    }

    fn lookup(&self, ir_loc: IrSourceLoc) -> Option<SourceLoc> {
        (!ir_loc.is_default())
            .then(|| self.entries.get(usize::try_from(ir_loc.bits()).ok()?))
            .flatten()
            .copied()
    }
}

/// Returns the opening source location of block 0 for function prologue attribution.
pub(super) fn entry_loc(code: &Code) -> Lowered<SourceLoc> {
    let first = code.blocks.first().ok_or_else(unsupported)?;
    Ok(first
        .statements
        .first()
        .map_or(first.terminator.loc, |stmt| stmt.loc))
}

#[derive(Clone)]
struct DebugBuffer {
    writer: EndianVec<LittleEndian>,
    relocations: Vec<DwarfRelocation>,
}

impl DebugBuffer {
    fn new() -> DebugBuffer {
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

/// Appends DWARF v4 `.debug_abbrev`, `.debug_info` and `.debug_line` sections for one function.
pub(super) fn append_function_debug(
    body: &Body,
    func: &Function,
    compiled: &CompiledCode,
    locs: &DebugLocs,
    sections: &mut Vec<SectionRecord>,
    symbols: &mut Vec<SymbolRecord>,
    relocations: &mut Vec<RelocationRecord>,
) -> Lowered<()> {
    let code_len = u64::try_from(compiled.code_buffer().len()).map_err(|_| unsupported())?;
    if code_len == 0 {
        return Ok(());
    }
    if body.symbol.as_bytes().contains(&0) || body.files.iter().any(|p| p.as_bytes().contains(&0)) {
        return Err(unsupported());
    }
    let program = build_line_program(body, func, compiled, locs, code_len)?;
    let mut unit = build_dwarf_unit(body, code_len, program);
    let mut dwarf_sections = Sections::new(DebugBuffer::new());
    unit.write(&mut dwarf_sections).map_err(|_| unsupported())?;
    append_dwarf_sections(&dwarf_sections, sections, symbols, relocations)
}

fn dwarf_encoding() -> Encoding {
    Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 8,
    }
}

fn split_dwarf_path(path: &str) -> (Option<&[u8]>, &[u8]) {
    if path.is_empty() {
        return (None, b"<unknown>");
    }
    let Some((dir, file)) = path.rsplit_once('/') else {
        return (None, path.as_bytes());
    };
    if file.is_empty() {
        return (None, path.as_bytes());
    }
    let dir_bytes = if dir.is_empty() {
        &b"/"[..]
    } else {
        dir.as_bytes()
    };
    (Some(dir_bytes), file.as_bytes())
}

fn build_line_program(
    body: &Body,
    func: &Function,
    compiled: &CompiledCode,
    locs: &DebugLocs,
    code_len: u64,
) -> Lowered<LineProgram> {
    let code = body.code().ok_or_else(unsupported)?;
    let primary = body.files.first().map_or("<synthetic>", String::as_str);
    let (primary_dir, primary_file) = split_dwarf_path(primary);
    let mut program = LineProgram::new(
        dwarf_encoding(),
        LineEncoding::default(),
        LineString::String(b".".to_vec()),
        primary_dir.map(|bytes| LineString::String(bytes.to_vec())),
        LineString::String(primary_file.to_vec()),
        None,
    );
    let file_ids = register_files(&mut program, &body.files);
    let rows = collect_source_rows(func, compiled, locs, code_len);
    emit_sequence_rows(&mut program, &file_ids, &rows, entry_loc(code)?, code_len)?;
    Ok(program)
}

fn register_files(program: &mut LineProgram, files: &[String]) -> Vec<FileId> {
    files
        .iter()
        .map(|path| {
            let (dir, name) = split_dwarf_path(path);
            let dir_id = match dir {
                Some(bytes) => program.add_directory(LineString::String(bytes.to_vec())),
                None => program.default_directory(),
            };
            program.add_file(LineString::String(name.to_vec()), dir_id, None)
        })
        .collect()
}

fn collect_source_rows(
    func: &Function,
    compiled: &CompiledCode,
    locs: &DebugLocs,
    code_len: u64,
) -> Vec<(u64, SourceLoc)> {
    let base = func.params.base_srcloc();
    let mut rows: Vec<(u64, SourceLoc)> = Vec::new();
    for mach in compiled.buffer.get_srclocs_sorted() {
        let offset = u64::from(mach.start);
        let ir_loc = if mach.loc.is_abs() {
            mach.loc.as_abs()
        } else {
            mach.loc.relocate(base)
        };
        if let Some(src) = locs.lookup(ir_loc).filter(|_| offset < code_len) {
            push_source_row(&mut rows, offset, src);
        }
    }
    rows
}

fn push_source_row(rows: &mut Vec<(u64, SourceLoc)>, offset: u64, src: SourceLoc) {
    if let Some((last_offset, last_src)) = rows.last_mut() {
        if *last_offset == offset {
            *last_src = src;
            return;
        }
        if *last_src == src {
            return;
        }
    }
    rows.push((offset, src));
}

fn emit_sequence_rows(
    program: &mut LineProgram,
    file_ids: &[FileId],
    rows: &[(u64, SourceLoc)],
    entry: SourceLoc,
    code_len: u64,
) -> Lowered<()> {
    program.begin_sequence(Some(Address::Symbol {
        symbol: 0,
        addend: 0,
    }));
    if rows.is_empty() {
        emit_one_row(program, file_ids, 0, entry, true)?;
    } else {
        if rows[0].0 > 0 {
            emit_one_row(program, file_ids, 0, entry, false)?;
        }
        for (index, &(offset, loc)) in rows.iter().enumerate() {
            emit_one_row(program, file_ids, offset, loc, index == 0)?;
        }
    }
    program.end_sequence(code_len);
    Ok(())
}

fn emit_one_row(
    program: &mut LineProgram,
    file_ids: &[FileId],
    offset: u64,
    loc: SourceLoc,
    prologue_end: bool,
) -> Lowered<()> {
    let file_index = usize::try_from(loc.file).map_err(|_| unsupported())?;
    let file_id = *file_ids.get(file_index).ok_or_else(unsupported)?;
    let row = program.row();
    row.address_offset = offset;
    row.file = file_id;
    row.line = u64::from(loc.line);
    row.column = u64::from(loc.column);
    row.is_statement = true;
    row.prologue_end = prologue_end;
    program.generate_row();
    Ok(())
}

fn build_dwarf_unit(body: &Body, code_len: u64, program: LineProgram) -> DwarfUnit {
    let primary = body.files.first().map_or("<synthetic>", String::as_str);
    let fn_addr = Address::Symbol {
        symbol: 0,
        addend: 0,
    };
    let mut dwarf = DwarfUnit::new(dwarf_encoding());
    dwarf.unit.line_program = program;
    let root_id = dwarf.unit.root();
    let root = dwarf.unit.get_mut(root_id);
    root.set(
        gimli::DW_AT_language,
        AttributeValue::Language(gimli::DW_LANG_Rust),
    );
    root.set(
        gimli::DW_AT_name,
        AttributeValue::String(primary.as_bytes().to_vec()),
    );
    root.set(gimli::DW_AT_comp_dir, AttributeValue::String(b".".to_vec()));
    root.set(gimli::DW_AT_low_pc, AttributeValue::Address(fn_addr));
    root.set(gimli::DW_AT_high_pc, AttributeValue::Udata(code_len));

    let sub_id = dwarf.unit.add(root_id, gimli::DW_TAG_subprogram);
    let sub = dwarf.unit.get_mut(sub_id);
    let sym_bytes = body.symbol.as_bytes().to_vec();
    sub.set(gimli::DW_AT_name, AttributeValue::String(sym_bytes.clone()));
    sub.set(gimli::DW_AT_linkage_name, AttributeValue::String(sym_bytes));
    sub.set(gimli::DW_AT_low_pc, AttributeValue::Address(fn_addr));
    sub.set(gimli::DW_AT_high_pc, AttributeValue::Udata(code_len));
    dwarf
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

fn append_dwarf_sections(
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
