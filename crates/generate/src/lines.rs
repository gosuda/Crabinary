//! Minimal DWARF v4 line tables and compile units for generated code (D19, S1 task 15).

use std::path::Path;

use cranelift_codegen::CompiledCode;
use cranelift_codegen::ir::MaybeRelSourceLoc;
use gimli::write::{
    Address, AttributeValue, DwarfUnit, FileId, LineProgram, LineString, RelocationTarget, Sections,
};
use gimli::{
    DW_AT_comp_dir, DW_AT_high_pc, DW_AT_low_pc, DW_AT_name, Encoding, Format, LineEncoding,
    SectionId,
};
use instance::body::Body;
use instance::mir::SourceLoc;
use receipt::capability::capability_for_generate_construct;

use crate::dwarf::{RelocWriter, offset, reloc_kind};
use crate::lower::{Lowered, unsupported};
use crate::object::ObjectBuilder;
use crate::record::{RelocationRecord, SectionKind};

/// The line rows of one function: its source positions, its code and the
/// symbol that marks its first byte.
#[derive(Clone, Copy)]
pub(crate) struct LineInput<'a> {
    pub(crate) body: &'a Body,
    pub(crate) srclocs: &'a [SourceLoc],
    pub(crate) compiled: &'a CompiledCode,
    pub(crate) function: usize,
}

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
    let unknown = ["<unknown>".to_owned()];
    let files = if files.is_empty() { &unknown } else { files };
    files
        .iter()
        .map(|file| {
            let name = if file.is_empty() { "<unknown>" } else { file };
            program.add_file(
                LineString::String(name.as_bytes().to_vec()),
                program.default_directory(),
                None,
            )
        })
        .collect()
}

fn add_row(program: &mut LineProgram, address: u64, file: FileId, loc: (u32, u32)) {
    let row = program.row();
    row.address_offset = address;
    row.file = file;
    row.line = u64::from(loc.0.max(1));
    row.column = u64::from(loc.1);
    row.is_statement = true;
    program.generate_row();
}

fn add_compiled_rows(program: &mut LineProgram, input: LineInput<'_>, files: &[FileId]) {
    let mut emitted = false;
    for source in input.compiled.buffer.get_srclocs_sorted() {
        let Some(loc) = source_of(input.srclocs, source.loc) else {
            continue;
        };
        let file = usize::try_from(loc.file)
            .ok()
            .and_then(|index| files.get(index))
            .copied()
            .unwrap_or(files[0]);
        add_row(
            program,
            u64::from(source.start),
            file,
            (loc.line, loc.column),
        );
        emitted = true;
    }
    if !emitted {
        add_row(program, 0, files[0], (1, 1));
    }
    program.end_sequence(input.compiled.buffer.data().len() as u64);
}

fn source_of(srclocs: &[SourceLoc], loc: MaybeRelSourceLoc) -> Option<SourceLoc> {
    let bits = loc.is_abs().then(|| loc.as_abs().bits())?;
    let index = usize::try_from(bits.checked_sub(1)?).ok()?;
    srclocs.get(index).copied()
}

fn program(input: LineInput<'_>, encoding: Encoding, source: &str, dir: &str) -> LineProgram {
    let mut program = LineProgram::new(
        encoding,
        LineEncoding::default(),
        LineString::String(dir.as_bytes().to_vec()),
        None,
        LineString::String(source.as_bytes().to_vec()),
        None,
    );
    let files = add_files(&mut program, &input.body.files);
    program.begin_sequence(Some(Address::Symbol {
        symbol: 0,
        addend: 0,
    }));
    add_compiled_rows(&mut program, input, &files);
    program
}

fn dwarf_unit(input: LineInput<'_>) -> DwarfUnit {
    let encoding = Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 8,
    };
    let source = fallback_source(&input.body.files);
    let dir = compile_directory(&source);
    let program = program(input, encoding, &source, &dir);
    let mut dwarf = DwarfUnit::new(encoding);
    let name = dwarf.strings.add(source.into_bytes());
    let dir = dwarf.strings.add(dir.into_bytes());
    let root = dwarf.unit.root();
    let entry = dwarf.unit.get_mut(root);
    entry.set(DW_AT_name, AttributeValue::StringRef(name));
    entry.set(DW_AT_comp_dir, AttributeValue::StringRef(dir));
    let start = Address::Symbol {
        symbol: 0,
        addend: 0,
    };
    entry.set(DW_AT_low_pc, AttributeValue::Address(start));
    let length = input.compiled.buffer.data().len() as u64;
    entry.set(DW_AT_high_pc, AttributeValue::Udata(length));
    dwarf.unit.line_program = program;
    dwarf
}

/// Adds the debug sections of one function with their relocations.
pub(crate) fn append(object: &mut ObjectBuilder, input: LineInput<'_>) -> Lowered<()> {
    let mut sections = Sections::new(RelocWriter::new());
    dwarf_unit(input)
        .write(&mut sections)
        .map_err(|_| capability_for_generate_construct("line-info"))?;
    let mut written = Vec::new();
    sections
        .for_each(|id, writer| {
            if !writer.data.slice().is_empty() {
                written.push((id, writer.clone()));
            }
            Ok::<(), ()>(())
        })
        .map_err(|()| unsupported())?;
    let labels: Vec<(SectionId, usize, usize)> = written
        .iter()
        .map(|(id, writer)| add_section(object, *id, writer))
        .collect();
    for ((_, writer), (_, section, _)) in written.iter().zip(&labels) {
        relocate(object, writer, *section, (&labels, input.function))?;
    }
    Ok(())
}

fn add_section(
    object: &mut ObjectBuilder,
    id: SectionId,
    writer: &RelocWriter,
) -> (SectionId, usize, usize) {
    let section = object.section(
        id.name().to_owned(),
        SectionKind::Debug,
        1,
        writer.data.slice().to_vec(),
    );
    let label = object.label(format!(".Lcrabinary{}", id.name()), section);
    (id, section, label)
}

fn relocate(
    object: &mut ObjectBuilder,
    writer: &RelocWriter,
    section: usize,
    targets: (&[(SectionId, usize, usize)], usize),
) -> Lowered<()> {
    for relocation in &writer.relocations {
        let symbol = match relocation.target {
            RelocationTarget::Symbol(_) => targets.1,
            RelocationTarget::Section(id) => section_label(targets.0, id)?,
        };
        object.relocate(RelocationRecord {
            section,
            offset: offset(relocation)?,
            symbol,
            kind: reloc_kind(relocation)?,
            addend: relocation.addend,
        });
    }
    Ok(())
}

fn section_label(labels: &[(SectionId, usize, usize)], id: SectionId) -> Lowered<usize> {
    labels
        .iter()
        .find(|(section, _, _)| *section == id)
        .map(|(_, _, label)| *label)
        .ok_or_else(unsupported)
}
