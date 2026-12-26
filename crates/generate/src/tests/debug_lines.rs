use gimli::{
    Dwarf, DwarfSections, EndianSlice, FileEntry, LineProgramHeader, LittleEndian, SectionId, Unit,
};
use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{Body, BodyKind, Code, Linkage, TargetDescriptor, Visibility};
use instance::key::Options;
use instance::layout::LayoutTable;
use instance::mir::{BinaryOp, Block, Operand, Rvalue, SourceLoc, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Terminator, TerminatorKind};
use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol, RelocationTarget};
use object::{Object, RelocationKind};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{AARCH64_LINUX, U32, X86_64_LINUX, cpu_for_triple, layout, options, place, static_raw};
use crate::{CodeRecord, SectionKind, generate};

const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

type SliceReader<'a> = EndianSlice<'a, LittleEndian>;

fn debug_options(debug_lines: bool) -> Options {
    Options {
        debug_lines,
        ..options()
    }
}

fn multiline_raw(triple: &str, symbol: &str, base_line: u32) -> RawInstance {
    let loc_a = SourceLoc {
        file: 0,
        line: base_line,
        column: 5,
    };
    let loc_b = SourceLoc {
        file: 1,
        line: base_line + 10,
        column: 9,
    };
    let loc_ret = SourceLoc {
        file: 2,
        line: base_line + 2,
        column: 2,
    };
    let stmt_a = Statement {
        loc: loc_a,
        kind: StatementKind::Assign {
            place: place(2),
            value: Rvalue::Binary {
                op: BinaryOp::Add,
                left: Operand::Copy(place(1)),
                right: Operand::Copy(place(1)),
            },
        },
    };
    let stmt_b = Statement {
        loc: loc_b,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Binary {
                op: BinaryOp::Mul,
                left: Operand::Copy(place(2)),
                right: Operand::Copy(place(1)),
            },
        },
    };
    let code = Code {
        abi: AbiId(0),
        locals: vec![U32, U32, U32],
        arg_count: 1,
        blocks: vec![Block {
            statements: vec![stmt_a, stmt_b],
            terminator: Terminator {
                loc: loc_ret,
                kind: TerminatorKind::Return,
            },
            cleanup: false,
        }],
    };
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![ArgAbi {
            layout: U32,
            mode: PassMode::Direct(Extension::None),
        }],
        ret: ArgAbi {
            layout: U32,
            mode: PassMode::Direct(Extension::None),
        },
        variadic: false,
        fixed_count: 1,
        can_unwind: false,
    };
    let body = Body {
        kind: BodyKind::Function(code),
        symbol: symbol.to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Default,
        section: None,
        layouts: LayoutTable(vec![layout()]),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: "/workspace".to_owned(),
        files: vec![
            "/abs/main.rs".to_owned(),
            "src/helper.rs".to_owned(),
            "root.rs".to_owned(),
        ],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab debug lines test")),
        body,
        abis: AbiRecords(vec![abi]),
    }
}

fn lower_multiline(triple: &str, symbol: &str, base_line: u32, debug_lines: bool) -> CodeRecord {
    let raw = multiline_raw(triple, symbol, base_line);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the multiline instance verifies");
    generate(body, abis, debug_options(debug_lines)).expect("multiline lowering succeeds")
}

fn relocated_dwarf_section(object: &object::File<'_>, id: SectionId) -> Vec<u8> {
    let macho_name = format!("__{}", id.name().trim_start_matches('.'));
    let Some(section) = object
        .sections()
        .find(|sec| sec.name() == Ok(id.name()) || sec.name() == Ok(macho_name.as_str()))
    else {
        return Vec::new();
    };
    let mut bytes = section.data().expect("section data reads").to_vec();
    for (offset, reloc) in section.relocations() {
        apply_test_reloc(object, &mut bytes, offset, &reloc);
    }
    bytes
}

fn apply_test_reloc(
    object: &object::File<'_>,
    bytes: &mut [u8],
    offset: u64,
    reloc: &object::Relocation,
) {
    let target_val = match reloc.target() {
        RelocationTarget::Symbol(sym_idx) => object
            .symbol_by_index(sym_idx)
            .map_or(0, |sym| sym.address()),
        RelocationTarget::Section(sec_idx) => object
            .section_by_index(sec_idx)
            .map_or(0, |sec| sec.address()),
        _ => 0,
    };
    let start = usize::try_from(offset).expect("relocation offset fits usize");
    match (reloc.kind(), reloc.size()) {
        (RelocationKind::Absolute | RelocationKind::SectionOffset, 32) => {
            let implicit = implicit_u32(bytes, start, reloc.has_implicit_addend());
            let value = i128::from(target_val) + i128::from(reloc.addend()) + implicit;
            let encoded = u32::try_from(value).expect("32-bit test relocation fits u32");
            bytes[start..start + 4].copy_from_slice(&encoded.to_le_bytes());
        }
        (RelocationKind::Absolute, 64) => {
            let implicit = implicit_i64(bytes, start, reloc.has_implicit_addend());
            let value = i128::from(target_val) + i128::from(reloc.addend()) + implicit;
            let encoded = u64::try_from(value).expect("64-bit test relocation fits u64");
            bytes[start..start + 8].copy_from_slice(&encoded.to_le_bytes());
        }
        _ => {}
    }
}

fn implicit_u32(bytes: &[u8], start: usize, enabled: bool) -> i128 {
    if !enabled {
        return 0;
    }
    let raw: [u8; 4] = bytes[start..start + 4].try_into().unwrap();
    i128::from(u32::from_le_bytes(raw))
}

fn implicit_i64(bytes: &[u8], start: usize, enabled: bool) -> i128 {
    if !enabled {
        return 0;
    }
    let raw: [u8; 8] = bytes[start..start + 8].try_into().unwrap();
    i128::from(i64::from_le_bytes(raw))
}

fn parse_unit_lines(bytes: &[u8]) -> Vec<Vec<(String, u64)>> {
    let object = object::File::parse(bytes).expect("emitted object parses");
    let sections =
        DwarfSections::load(|id| Ok::<_, gimli::Error>(relocated_dwarf_section(&object, id)))
            .expect("DWARF sections load");
    let dwarf: Dwarf<SliceReader<'_>> = sections.borrow(|sec| EndianSlice::new(sec, LittleEndian));
    let mut units_out = Vec::new();
    let mut iter = dwarf.units();
    while let Some(header) = iter.next().expect("unit header reads") {
        let unit = dwarf.unit(header).expect("unit parses");
        let comp = unit
            .comp_dir
            .as_ref()
            .map(|dir| dir.to_string_lossy().into_owned());
        assert_eq!(comp.as_deref(), Some("/workspace"));
        units_out.push(decode_unit_rows(&dwarf, &unit));
    }
    units_out
}

fn decode_unit_rows(
    dwarf: &Dwarf<SliceReader<'_>>,
    unit: &Unit<SliceReader<'_>>,
) -> Vec<(String, u64)> {
    let program = unit.line_program.clone().expect("unit has a line program");
    let mut unit_rows = Vec::new();
    let mut rows = program.rows();
    while let Some((line_header, row)) = rows.next_row().expect("line row decodes") {
        if !row.end_sequence() {
            let file = row.file(line_header).expect("row references a valid file");
            let full = format_dwarf_file(dwarf, unit, line_header, file);
            let line = row.line().map_or(0, std::num::NonZeroU64::get);
            unit_rows.push((full, line));
        }
    }
    unit_rows
}

fn format_dwarf_file(
    dwarf: &Dwarf<SliceReader<'_>>,
    unit: &Unit<SliceReader<'_>>,
    line_header: &LineProgramHeader<SliceReader<'_>>,
    file: &FileEntry<SliceReader<'_>>,
) -> String {
    let mut full = directory_prefix(dwarf, unit, line_header, file);
    let name_str = dwarf
        .attr_string(unit, file.path_name())
        .expect("file name reads");
    full.push_str(&name_str.to_string_lossy());
    full
}

fn directory_prefix(
    dwarf: &Dwarf<SliceReader<'_>>,
    unit: &Unit<SliceReader<'_>>,
    line_header: &LineProgramHeader<SliceReader<'_>>,
    file: &FileEntry<SliceReader<'_>>,
) -> String {
    let Some(dir) = file.directory(line_header) else {
        return String::new();
    };
    let dir_str = dwarf.attr_string(unit, dir).expect("dir string reads");
    let text = dir_str.to_string_lossy();
    let resolved = if text.starts_with('/') {
        text.into_owned()
    } else if let Some(comp) = unit.comp_dir.as_ref() {
        format!("{}/{text}", comp.to_string_lossy())
    } else {
        text.into_owned()
    };
    if resolved.ends_with('/') {
        resolved
    } else {
        format!("{resolved}/")
    }
}

fn check_debug_level_zero_emits_no_debug_sections() {
    for triple in [
        X86_64_LINUX,
        AARCH64_LINUX,
        X86_64_MACOS,
        AARCH64_MACOS,
        X86_64_WINDOWS,
        AARCH64_WINDOWS,
    ] {
        let record = lower_multiline(triple, "compute", 10, false);
        assert!(
            !record
                .sections()
                .iter()
                .any(|sec| sec.kind == SectionKind::Debug)
        );
        let bytes = record.emit().expect("level-0 object emits");
        assert_eq!(parse_unit_lines(&bytes).len(), 0);
    }
}

fn check_debug_lines_emit_valid_dwarf_across_all_supported_formats() {
    for triple in [
        X86_64_LINUX,
        AARCH64_LINUX,
        X86_64_MACOS,
        AARCH64_MACOS,
        X86_64_WINDOWS,
        AARCH64_WINDOWS,
    ] {
        let record = lower_multiline(triple, "compute", 10, true);
        assert!(
            record
                .sections()
                .iter()
                .any(|sec| sec.name == ".debug_line" && sec.kind == SectionKind::Debug)
        );
        let bytes = record.emit().expect("debug-line object emits");
        let units = parse_unit_lines(&bytes);
        assert_eq!(units.len(), 1, "{triple}");
        let rows = &units[0];
        assert!(
            rows.contains(&("/abs/main.rs".to_owned(), 10)),
            "{triple}: {rows:?}"
        );
        assert!(
            rows.contains(&("/workspace/src/helper.rs".to_owned(), 20)),
            "{triple}: {rows:?}"
        );
        assert!(
            rows.contains(&("/workspace/root.rs".to_owned(), 12)),
            "{triple}: {rows:?}"
        );
    }
}

fn check_merged_records_preserve_distinct_unit_line_tables() {
    for triple in [X86_64_LINUX, AARCH64_MACOS, X86_64_WINDOWS] {
        let first = lower_multiline(triple, "first_fn", 10, true);
        let second = lower_multiline(triple, "second_fn", 50, true);
        let merged = CodeRecord::merge(&[first, second]).expect("records merge");
        let bytes = merged.emit().expect("merged debug object emits");
        let units = parse_unit_lines(&bytes);
        assert_eq!(units.len(), 2, "{triple}");
        assert!(units[0].contains(&("/abs/main.rs".to_owned(), 10)));
        assert!(units[0].contains(&("/workspace/src/helper.rs".to_owned(), 20)));
        assert!(units[1].contains(&("/abs/main.rs".to_owned(), 50)));
        assert!(units[1].contains(&("/workspace/src/helper.rs".to_owned(), 60)));
    }
}

fn check_static_items_accept_debug_lines_without_emitting_line_tables() {
    let raw = static_raw(X86_64_LINUX);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("static verifies");
    let record =
        generate(body, abis, debug_options(true)).expect("static with debug_lines succeeds");
    assert!(
        !record
            .sections()
            .iter()
            .any(|sec| sec.kind == SectionKind::Debug)
    );
}

fn check_nul_bytes_in_dwarf_paths_return_capability_error_without_panic() {
    let mut raw = multiline_raw(X86_64_LINUX, "bad_path", 1);
    raw.body.files[0] = "bad\0path.rs".to_owned();
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("instance verifies");
    assert!(generate(body, abis, debug_options(true)).is_err());

    let mut bad_dir = multiline_raw(X86_64_LINUX, "bad_dir", 1);
    bad_dir.body.comp_dir = "/bad\0dir".to_owned();
    let pin = bad_dir.pin;
    let (body, abis) = verify(bad_dir, &pin).expect("instance verifies");
    assert!(generate(body, abis, debug_options(true)).is_err());
}

#[test]
fn debug_level_zero_emits_no_debug_sections() {
    check_debug_level_zero_emits_no_debug_sections();
}

#[test]
fn debug_lines_emit_valid_dwarf_across_all_supported_formats() {
    check_debug_lines_emit_valid_dwarf_across_all_supported_formats();
}

#[test]
fn merged_records_preserve_distinct_unit_line_tables() {
    check_merged_records_preserve_distinct_unit_line_tables();
}

#[test]
fn static_items_accept_debug_lines_without_emitting_line_tables() {
    check_static_items_accept_debug_lines_without_emitting_line_tables();
}

#[test]
fn nul_bytes_in_dwarf_paths_return_capability_error_without_panic() {
    check_nul_bytes_in_dwarf_paths_return_capability_error_without_panic();
}
