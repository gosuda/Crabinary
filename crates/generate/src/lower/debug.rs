//! DWARF v4 `.debug_line` and minimal compilation-unit construction (D19).

use cranelift_codegen::CompiledCode;
use cranelift_codegen::ir::{Function, SourceLoc as IrSourceLoc};
use gimli::write::{
    Address, AttributeValue, DwarfUnit, FileId, LineProgram, LineString, Range, RangeList,
    Sections, StringId,
};
use gimli::{Encoding, Format, LineEncoding};
use instance::body::{Body, Code};
use instance::mir::SourceLoc;

use super::debug_emit::{DebugBuffer, DebugOutput, append_dwarf_sections};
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

#[derive(Default)]
pub(crate) struct DebugUnit {
    lines: Option<Box<Lines>>,
}

struct Lines {
    dwarf: DwarfUnit,
    directory: StringId,
    ranges: Vec<Range>,
    targets: Vec<usize>,
}

pub(super) fn append_function_debug(
    body: &Body,
    func: &Function,
    compiled: &CompiledCode,
    locs: &DebugLocs,
    group: Option<&mut DebugUnit>,
    output: DebugOutput<'_>,
) -> Lowered<()> {
    let length = u64::try_from(compiled.code_buffer().len()).map_err(|_| unsupported())?;
    if length == 0 {
        return Ok(());
    }
    if has_interior_nul(body) {
        return Err(unsupported());
    }
    let rows = collect_source_rows(func, compiled, locs, length);
    if let Some(group) = group {
        let lines = group
            .lines
            .get_or_insert_with(|| Box::new(Lines::new(body)));
        return lines.add(body, &rows, length);
    }
    let mut lines = Lines::new(body);
    lines.add(body, &rows, length)?;
    lines.targets.push(0);
    lines.write(output)
}

impl DebugUnit {
    pub(crate) fn bind(&mut self, symbol: usize) {
        if let Some(lines) = &mut self.lines
            && lines.targets.len() < lines.ranges.len()
        {
            lines.targets.push(symbol);
        }
    }

    pub(crate) fn write(
        self,
        sections: &mut Vec<SectionRecord>,
        symbols: &mut Vec<SymbolRecord>,
        relocations: &mut Vec<RelocationRecord>,
    ) -> Lowered<()> {
        if let Some(lines) = self.lines {
            lines.write((sections, symbols, relocations))?;
        }
        Ok(())
    }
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
    if !path.starts_with('/') {
        return (None, path.as_bytes());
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

impl Lines {
    fn new(body: &Body) -> Self {
        let primary = body.files.first().map_or("<synthetic>", String::as_str);
        let (primary_dir, primary_file) = split_dwarf_path(primary);
        let mut dwarf = DwarfUnit::new(dwarf_encoding());
        dwarf.unit.line_program = LineProgram::new(
            dwarf_encoding(),
            LineEncoding::default(),
            LineString::String(Vec::new()),
            primary_dir.map(|bytes| LineString::String(bytes.to_vec())),
            LineString::String(primary_file.to_vec()),
            None,
        );
        let name = dwarf.strings.add(primary.as_bytes());
        let directory = dwarf.strings.add(comp_dir_bytes(body));
        let root = dwarf.unit.get_mut(dwarf.unit.root());
        root.set(
            gimli::DW_AT_language,
            AttributeValue::Language(gimli::DW_LANG_Rust),
        );
        root.set(gimli::DW_AT_name, AttributeValue::StringRef(name));
        root.set(gimli::DW_AT_comp_dir, AttributeValue::StringRef(directory));
        Self {
            dwarf,
            directory,
            ranges: Vec::new(),
            targets: Vec::new(),
        }
    }

    fn add(&mut self, body: &Body, rows: &[(u64, SourceLoc)], length: u64) -> Lowered<()> {
        if self.dwarf.strings.get(self.directory) != comp_dir_bytes(body) {
            return Err(unsupported());
        }
        let entry = entry_loc(body.code().ok_or_else(unsupported)?)?;
        let begin = Address::Symbol {
            symbol: self.ranges.len(),
            addend: 0,
        };
        let program = &mut self.dwarf.unit.line_program;
        let files = register_files(program, &body.files);
        program.begin_sequence(Some(begin));
        emit_sequence_rows(program, &files, rows, entry)?;
        program.end_sequence(length);
        self.ranges.push(Range::StartLength { begin, length });
        Ok(())
    }

    fn write(mut self, output: DebugOutput<'_>) -> Lowered<()> {
        let root = self.dwarf.unit.root();
        if let [Range::StartLength { begin, length }] = self.ranges.as_slice() {
            let symbol = self
                .targets
                .first()
                .and_then(|index| output.1.get(*index))
                .ok_or_else(unsupported)?;
            single_function(&mut self.dwarf, &symbol.name, *begin, *length);
        } else {
            let ranges = self.dwarf.unit.ranges.add(RangeList(self.ranges));
            self.dwarf
                .unit
                .get_mut(root)
                .set(gimli::DW_AT_ranges, AttributeValue::RangeListRef(ranges));
        }
        let mut sections = Sections::new(DebugBuffer::new());
        self.dwarf.write(&mut sections).map_err(|_| unsupported())?;
        append_dwarf_sections(&mut sections, &self.targets, output)
    }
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
) -> Lowered<()> {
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

fn single_function(dwarf: &mut DwarfUnit, symbol: &str, begin: Address, length: u64) {
    let root = dwarf.unit.root();
    let name = dwarf.strings.add(symbol.as_bytes());
    let sub = dwarf.unit.add(root, gimli::DW_TAG_subprogram);
    let entry = dwarf.unit.get_mut(sub);
    entry.set(gimli::DW_AT_name, AttributeValue::StringRef(name));
    entry.set(gimli::DW_AT_linkage_name, AttributeValue::StringRef(name));
    for id in [root, sub] {
        let entry = dwarf.unit.get_mut(id);
        entry.set(gimli::DW_AT_low_pc, AttributeValue::Address(begin));
        entry.set(gimli::DW_AT_high_pc, AttributeValue::Udata(length));
    }
}
