//! Pinned Rust 1.101.0 compiler CLI option decoding for unit receipts, lane preclassification, and output discovery (D3, D19, D22, D45, D51).

mod profile;

use std::ffi::OsString;
use std::path::{Path, PathBuf};

pub(crate) use profile::{asks_more_than_line_tables, selected_linker, unit_debuginfo};

/// Returns the target triple selected by `--target`, or `HOST_TRIPLE` when omitted.
#[must_use]
pub(crate) fn target_triple(args: &[OsString]) -> String {
    last_flag_value(args, "--target", "--target=")
        .unwrap_or_else(|| platform::host::HOST_TRIPLE.to_owned())
}

/// Returns the first reference-only output kind named in `--emit`, if any (lane rule 7).
#[must_use]
pub(crate) fn preclassified_emit_kind(args: &[OsString]) -> Option<&'static str> {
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
pub(crate) fn needs_codegen(args: &[OsString]) -> bool {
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
pub(super) fn crate_name(args: &[OsString]) -> Option<String> {
    last_flag_value(args, "--crate-name", "--crate-name=")
}

/// Collects explicit output paths from `-o <path>` and `--emit=<kind>=<path>`.
#[must_use]
pub(super) fn explicit_output_paths(args: &[OsString]) -> Vec<PathBuf> {
    let mut paths = dash_o_paths(args);
    paths.extend(emit_equal_paths(args));
    paths
}

fn dash_o_paths(args: &[OsString]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        if let Some(path) = step_dash_o(arg, &mut iter) {
            paths.push(path);
        }
    }
    paths
}

fn step_dash_o<'a>(
    arg: &OsString,
    iter: &mut impl Iterator<Item = &'a OsString>,
) -> Option<PathBuf> {
    let text = arg.to_str()?;
    if text == "-o" {
        return iter.next().map(PathBuf::from);
    }
    let rest = text.strip_prefix("-o")?;
    (!rest.is_empty() && !text.starts_with("--")).then(|| PathBuf::from(rest))
}

fn emit_equal_paths(args: &[OsString]) -> Vec<PathBuf> {
    emit_specs(args)
        .into_iter()
        .flat_map(|spec| emit_paths_in_spec(&spec))
        .collect()
}

fn emit_paths_in_spec(spec: &str) -> Vec<PathBuf> {
    spec.split(',')
        .filter_map(|entry| {
            let (_, path) = entry.split_once('=')?;
            (!path.is_empty()).then(|| PathBuf::from(path))
        })
        .collect()
}

/// Finds the primary `.rs` input path argument when `--emit=dep-info` was not used.
#[must_use]
pub(super) fn primary_source_arg(args: &[OsString]) -> Option<PathBuf> {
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

pub(crate) fn takes_separate_value(flag: &str) -> bool {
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
            | "--print"
            | "-A"
            | "-W"
            | "-D"
            | "-F"
            | "--cap-lints"
            | "--color"
            | "--diagnostic-width"
            | "--remap-path-scope"
            | "--explain"
            | "--force-warn"
            | "--allow"
            | "--warn"
            | "--deny"
            | "--forbid"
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
        if arg == "--" {
            break;
        }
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
    if takes_separate_value(text) {
        let _ = iter.next();
        return None;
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
