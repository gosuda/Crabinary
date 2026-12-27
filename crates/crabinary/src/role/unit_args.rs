//! Compiler-role argument inspection for S1 unit receipts and output indexing (D19, D22, D45, D51).

mod profile;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub use profile::asks_more_than_line_tables;
pub use profile::{selected_linker, unit_debuginfo};

/// Returns `true` when `args` asks `rustc` for printed information rather than compiling a unit.
#[must_use]
pub fn is_query_invocation(args: &[OsString]) -> bool {
    args.iter().filter_map(|arg| arg.to_str()).any(|text| {
        matches!(
            text,
            "-V" | "--version" | "-vV" | "-h" | "--help" | "--print" | "--explain"
        ) || text.starts_with("--print=")
            || text.starts_with("--explain=")
    })
}

/// Returns the first reference-only output kind named in `--emit`, if any (lane rule 7).
#[must_use]
pub fn preclassified_emit_kind(args: &[OsString]) -> Option<&'static str> {
    emit_specs(args)
        .into_iter()
        .find_map(|spec| first_reference_emit_in_spec(&spec))
}

fn first_reference_emit_in_spec(spec: &str) -> Option<&'static str> {
    spec.split(',').find_map(|entry| {
        let kind = entry.split('=').next().unwrap_or_default();
        match_reference_emit(kind)
    })
}

fn match_reference_emit(kind: &str) -> Option<&'static str> {
    match kind {
        "obj" => Some("obj"),
        "asm" => Some("asm"),
        "llvm-bc" => Some("llvm-bc"),
        "llvm-ir" => Some("llvm-ir"),
        "mir" => Some("mir"),
        _ => None,
    }
}

/// Whether the finalized `--emit` set requires code generation (D22).
#[must_use]
pub fn needs_codegen(args: &[OsString]) -> bool {
    let specs = emit_specs(args);
    if specs.is_empty() {
        return true;
    }
    specs.iter().any(|spec| {
        spec.split(',').any(|entry| {
            let kind = entry.split('=').next().unwrap_or_default();
            !kind.is_empty() && kind != "metadata" && kind != "dep-info"
        })
    })
}

/// Extracts the last `--crate-name` argument value.
#[must_use]
pub fn crate_name(args: &[OsString]) -> Option<String> {
    last_flag_value(args, "--crate-name", "--crate-name=")
}

/// Finds the primary `.rs` input path argument when `--emit=dep-info` was not used.
#[must_use]
pub fn primary_source_arg(args: &[OsString]) -> Option<PathBuf> {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if takes_separate_value(text) {
            let _ = iter.next();
            continue;
        }
        if is_rust_source_positional(text) {
            return Some(PathBuf::from(text));
        }
    }
    None
}

fn is_rust_source_positional(text: &str) -> bool {
    !text.starts_with('-')
        && text != "-"
        && Path::new(text)
            .extension()
            .is_some_and(|ext| ext.eq_ignore_ascii_case("rs"))
}

fn takes_separate_value(flag: &str) -> bool {
    matches!(
        flag,
        "--crate-name"
            | "--crate-type"
            | "--edition"
            | "--emit"
            | "--out-dir"
            | "-o"
            | "-C"
            | "--codegen"
            | "-L"
            | "-l"
            | "--extern"
            | "--cfg"
            | "--check-cfg"
            | "--target"
            | "--sysroot"
            | "--error-format"
            | "--json"
            | "--remap-path-prefix"
            | "-A"
            | "-W"
            | "-D"
            | "-F"
            | "--cap-lints"
            | "--color"
    )
}

fn emit_specs(args: &[OsString]) -> Vec<String> {
    collect_flag_values(args, "--emit", "--emit=")
}

fn last_flag_value(args: &[OsString], flag: &str, prefix: &str) -> Option<String> {
    collect_flag_values(args, flag, prefix)
        .into_iter()
        .next_back()
}

fn collect_flag_values(args: &[OsString], flag: &str, prefix: &str) -> Vec<String> {
    let mut values = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(val) = step_flag_value(arg, flag, prefix, &mut iter) {
            values.push(val);
        }
    }
    values
}

fn step_flag_value<'a>(
    arg: &OsString,
    flag: &str,
    prefix: &str,
    iter: &mut impl Iterator<Item = &'a OsString>,
) -> Option<String> {
    let text = arg.to_str()?;
    if text == flag {
        return iter.next()?.to_str().map(str::to_owned);
    }
    text.strip_prefix(prefix).map(str::to_owned)
}

pub(super) fn codegen_options(args: &[OsString]) -> Vec<String> {
    let mut opts = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(text) = arg.to_str()
            && let Some(opt) = step_codegen_arg(text, &mut iter)
        {
            opts.push(opt);
        }
    }
    opts
}

pub(crate) fn step_codegen_arg<'a>(
    text: &str,
    iter: &mut impl Iterator<Item = &'a OsString>,
) -> Option<String> {
    if text == "-C" || text == "--codegen" {
        return iter.next()?.to_str().map(str::to_owned);
    }
    if let Some(rest) = text.strip_prefix("--codegen=") {
        return Some(rest.to_owned());
    }
    if let Some(rest) = text.strip_prefix("-C")
        && !rest.is_empty()
        && !text.starts_with("--")
    {
        return Some(rest.trim_start_matches('=').to_owned());
    }
    None
}
