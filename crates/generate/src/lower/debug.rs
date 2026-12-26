//! DWARF v4 `.debug_line` and minimal compilation-unit construction (D19).

use cranelift_codegen::CompiledCode;
use cranelift_codegen::ir::{Function, SourceLoc as IrSourceLoc};
use gimli::write::{Address, AttributeValue, DwarfUnit, FileId, LineProgram, LineString, Sections};
use gimli::{Encoding, Format, LineEncoding};
use instance::body::{Body, Code};
use instance::mir::SourceLoc;

use super::debug_emit::{DebugBuffer, append_dwarf_sections};
use super::{Lowered, unsupported};
use crate::record::{RelocationRecord, SectionRecord, SymbolRecord};

const MAX_IR_SRCLOC: u32 = 0x7fff_ffff;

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

fn has_interior_nul(body: &Body) -> bool {
    body.symbol.as_bytes().contains(&0)
        || body.comp_dir.as_bytes().contains(&0)
        || body.files.iter().any(|path| path.as_bytes().contains(&0))
}

fn comp_dir_bytes(body: &Body) -> &[u8] {
    if body.comp_dir.is_empty() {
        b"."
    } else {
        body.comp_dir.as_bytes()
    }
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
    if has_interior_nul(body) {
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
        LineString::String(comp_dir_bytes(body).to_vec()),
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
    root.set(
        gimli::DW_AT_comp_dir,
        AttributeValue::String(comp_dir_bytes(body).to_vec()),
    );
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
