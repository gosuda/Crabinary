//! Minimal DWARF v4 line tables and compile units for generated code (D19, S1 task 15).

use std::path::Path;

use cranelift_codegen::CompiledCode;
use cranelift_codegen::ir::MaybeRelSourceLoc;
use gimli::write::{
    Address, AttributeValue, DwarfUnit, FileId, LineProgram, LineString, Range, RangeList,
    RelocationTarget, Sections,
};
use gimli::{
    DW_AT_comp_dir, DW_AT_high_pc, DW_AT_low_pc, DW_AT_name, DW_AT_ranges, Encoding, Format,
    LineEncoding, SectionId,
};
use instance::body::Body;
use instance::mir::SourceLoc;
use receipt::capability::capability_for_generate_construct;

use crate::dwarf::{RelocWriter, offset, reloc_kind};
use crate::lower::{Lowered, construct, unsupported};
use crate::object::ObjectBuilder;
use crate::record::{RelocationRecord, SectionKind};

/// One emitted code section: its source positions, its code and the
/// symbol that marks its first byte.
#[derive(Clone, Copy)]
pub(crate) struct CodeSection<'a> {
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

fn add_compiled_rows(program: &mut LineProgram, section: &CodeSection<'_>, files: &[FileId]) {
    let mut emitted = false;
    for source in section.compiled.buffer.get_srclocs_sorted() {
        let Some(loc) = source_of(section.srclocs, source.loc) else {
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
    program.end_sequence(section.compiled.buffer.data().len() as u64);
}

fn source_of(srclocs: &[SourceLoc], loc: MaybeRelSourceLoc) -> Option<SourceLoc> {
    let bits = loc.is_abs().then(|| loc.as_abs().bits())?;
    let index = usize::try_from(bits.checked_sub(1)?).ok()?;
    srclocs.get(index).copied()
}

fn program(
    sections: &[CodeSection<'_>],
    encoding: Encoding,
    source: &str,
    dir: &str,
) -> LineProgram {
    let mut program = LineProgram::new(
        encoding,
        LineEncoding::default(),
        LineString::String(dir.as_bytes().to_vec()),
        None,
        LineString::String(source.as_bytes().to_vec()),
        None,
    );
    let files = add_files(&mut program, &sections[0].body.files);
    for (index, section) in sections.iter().enumerate() {
        program.begin_sequence(Some(Address::Symbol {
            symbol: index,
            addend: 0,
        }));
        add_compiled_rows(&mut program, section, &files);
    }
    program
}

fn dwarf_unit(sections: &[CodeSection<'_>]) -> DwarfUnit {
    let encoding = Encoding {
        format: Format::Dwarf32,
        version: 4,
        address_size: 8,
    };
    let source = fallback_source(&sections[0].body.files);
    let dir = compile_directory(&source);
    let program = program(sections, encoding, &source, &dir);
    let mut dwarf = DwarfUnit::new(encoding);
    let name = dwarf.strings.add(source.into_bytes());
    let dir = dwarf.strings.add(dir.into_bytes());
    let ranges = if sections.len() == 1 {
        None
    } else {
        Some(
            dwarf.unit.ranges.add(RangeList(
                sections
                    .iter()
                    .enumerate()
                    .map(|(index, section)| Range::StartLength {
                        begin: Address::Symbol {
                            symbol: index,
                            addend: 0,
                        },
                        length: section.compiled.buffer.data().len() as u64,
                    })
                    .collect(),
            )),
        )
    };
    let root = dwarf.unit.root();
    let entry = dwarf.unit.get_mut(root);
    entry.set(DW_AT_name, AttributeValue::StringRef(name));
    entry.set(DW_AT_comp_dir, AttributeValue::StringRef(dir));
    if let Some(ranges) = ranges {
        entry.set(DW_AT_ranges, AttributeValue::RangeListRef(ranges));
    } else {
        let start = Address::Symbol {
            symbol: 0,
            addend: 0,
        };
        entry.set(DW_AT_low_pc, AttributeValue::Address(start));
        let length = sections[0].compiled.buffer.data().len() as u64;
        entry.set(DW_AT_high_pc, AttributeValue::Udata(length));
    }
    dwarf.unit.line_program = program;
    dwarf
}

/// Adds the debug sections of the emitted code sections with their relocations.
pub(crate) fn append(object: &mut ObjectBuilder, sections: &[CodeSection<'_>]) -> Lowered<()> {
    if sections.is_empty() {
        return Ok(());
    }
    let functions: Vec<usize> = sections.iter().map(|section| section.function).collect();
    let mut debug_sections = Sections::new(RelocWriter::new());
    dwarf_unit(sections)
        .write(&mut debug_sections)
        .map_err(|_| capability_for_generate_construct("line-info"))?;
    let mut written = Vec::new();
    debug_sections
        .for_each(|id, writer| {
            if !writer.data.slice().is_empty() {
                written.push((id, writer.clone()));
            }
            Ok::<(), ()>(())
        })
        .map_err(|()| construct("line-info"))?;
    let labels: Vec<(SectionId, usize, usize)> = written
        .iter()
        .map(|(id, writer)| add_section(object, *id, writer))
        .collect();
    for ((_, writer), (_, section, _)) in written.iter().zip(&labels) {
        relocate(object, writer, *section, (&labels, &functions))?;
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
    targets: (&[(SectionId, usize, usize)], &[usize]),
) -> Lowered<()> {
    for relocation in &writer.relocations {
        let symbol = match relocation.target {
            RelocationTarget::Symbol(index) => {
                targets.1.get(index).copied().ok_or_else(unsupported)?
            }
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
