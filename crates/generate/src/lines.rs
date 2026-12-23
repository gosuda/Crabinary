//! Minimal DWARF v4 line tables and compile units for generated code (D19, S1 task 15).

use std::path::Path;

use cranelift_codegen::CompiledCode;
use gimli::write::{
    Address, AttributeValue, DwarfUnit, EndianVec, FileId, LineProgram, LineString, Sections,
};
use gimli::{
    DW_AT_comp_dir, DW_AT_high_pc, DW_AT_low_pc, DW_AT_name, Encoding, Format, LineEncoding,
    LittleEndian,
};
use instance::body::Body;
use instance::mir::SourceLoc;
use receipt::capability::capability_for_generate_construct;

use crate::lower::Lowered;
use crate::record::{SectionKind, SectionRecord};

fn fallback_source(files: &[String]) -> String {
    files
        .first()
        .cloned()
        .unwrap_or_else(|| "<unknown>".to_owned())
}

fn compile_directory(source: &str) -> String {
    Path::new(source)
        .parent()
        .filter(|parent| !parent.as_os_str().is_empty())
        .map_or_else(
            || ".".to_owned(),
            |parent| parent.to_string_lossy().into_owned(),
        )
}

fn add_files(program: &mut LineProgram, files: &[String]) -> Vec<FileId> {
    if files.is_empty() {
        return vec![program.add_file(
            LineString::String(b"<unknown>".to_vec()),
            program.default_directory(),
            None,
        )];
    }
    let mut ids = Vec::with_capacity(files.len());
    for file in files {
        let name = if file.is_empty() { "<unknown>" } else { file };
        ids.push(program.add_file(
            LineString::String(name.as_bytes().to_vec()),
            program.default_directory(),
            None,
        ));
    }
    ids
}

fn row_file(file_ids: &[FileId], file: u32) -> FileId {
    usize::try_from(file)
        .ok()
        .and_then(|index| file_ids.get(index))
        .copied()
        .unwrap_or_else(|| file_ids[0])
}

#[derive(Clone, Copy)]
struct RowInput<'a> {
    compiled: &'a CompiledCode,
    srclocs: &'a [SourceLoc],
    file_ids: &'a [FileId],
    section_len: u64,
}

fn add_compiled_rows(program: &mut LineProgram, input: RowInput<'_>) {
    let RowInput {
        compiled,
        srclocs,
        file_ids,
        section_len,
    } = input;
    let mut emitted = false;
    for source in compiled.buffer.get_srclocs_sorted() {
        let loc = source.loc;
        if !loc.is_abs() {
            continue;
        }
        let Some(index) = loc.as_abs().bits().checked_sub(1) else {
            continue;
        };
        let Some(loc) = usize::try_from(index).ok().and_then(|i| srclocs.get(i)) else {
            continue;
        };
        let row = program.row();
        row.address_offset = u64::from(source.start);
        row.file = row_file(file_ids, loc.file);
        row.line = u64::from(loc.line.max(1));
        row.column = u64::from(loc.column);
        row.is_statement = true;
        program.generate_row();
        emitted = true;
    }
    if !emitted {
        let row = program.row();
        row.address_offset = 0;
        row.file = file_ids[0];
        row.line = 1;
        row.column = 1;
        program.generate_row();
    }
    program.end_sequence(section_len);
}

fn section(name: &str, bytes: Vec<u8>) -> SectionRecord {
    SectionRecord {
        name: name.to_owned(),
        kind: SectionKind::Debug,
        align: 1,
        bytes,
    }
}

/// Emits the debug line program and one minimal compile unit for a function.
pub(super) fn sections(
    body: &Body,
    srclocs: &[SourceLoc],
    compiled: &CompiledCode,
    section_len: u64,
) -> Lowered<Vec<SectionRecord>> {
    let encoding = Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 8,
    };
    let source = fallback_source(&body.files);
    let comp_dir = compile_directory(&source);
    let mut program = LineProgram::new(
        encoding,
        LineEncoding::default(),
        LineString::String(comp_dir.as_bytes().to_vec()),
        None,
        LineString::String(source.as_bytes().to_vec()),
        None,
    );
    let file_ids = add_files(&mut program, &body.files);
    program.begin_sequence(Some(Address::Constant(0)));
    add_compiled_rows(
        &mut program,
        RowInput {
            compiled,
            srclocs,
            file_ids: &file_ids,
            section_len,
        },
    );
    let mut dwarf = DwarfUnit::new(encoding);
    let name_id = dwarf.strings.add(source.as_bytes().to_vec());
    let comp_dir_id = dwarf.strings.add(comp_dir.as_bytes().to_vec());
    let root = dwarf.unit.root();
    let root_entry = dwarf.unit.get_mut(root);
    root_entry.set(DW_AT_name, AttributeValue::StringRef(name_id));
    root_entry.set(DW_AT_comp_dir, AttributeValue::StringRef(comp_dir_id));
    root_entry.set(DW_AT_low_pc, AttributeValue::Address(Address::Constant(0)));
    root_entry.set(
        DW_AT_high_pc,
        AttributeValue::Address(Address::Constant(section_len)),
    );
    dwarf.unit.line_program = program;
    let mut sections = Sections::new(EndianVec::new(LittleEndian));
    dwarf
        .write(&mut sections)
        .map_err(|_| capability_for_generate_construct("line-info"))?;
    Ok(vec![
        section(".debug_info", sections.debug_info.0.into_vec()),
        section(".debug_abbrev", sections.debug_abbrev.0.into_vec()),
        section(".debug_line", sections.debug_line.0.into_vec()),
        section(".debug_str", sections.debug_str.0.into_vec()),
    ])
}
