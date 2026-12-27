//! Adapter for pinned Rust 1.101.0 CLI queries, `rustdoc` flags, unit argument decoding, stderr JSON messages, and output discovery (D3, D51, D53).

mod cli;
mod unit_args;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use receipt::capability::{LtoRequested, lto_requested};
use serde::Deserialize;

pub(crate) use cli::{is_query_invocation, is_rustdoc_invocation, rewrite_rustdoc_args};
pub(crate) use unit_args::{
    preclassified_emit_kind, step_codegen_arg, target_triple, unit_debuginfo,
};

/// Version-independent unit facts decoded from compiler arguments, stderr messages, and dep-info outputs.
pub(crate) struct CompilerUnitFacts {
    /// Resolved existing output files produced by the unit.
    pub(crate) output_paths: Vec<PathBuf>,
    /// Resolved non-secret source input files referenced by the unit.
    pub(crate) source_paths: Vec<PathBuf>,
    /// Requested LTO mode when the finalized `--emit` set requires code generation (D22).
    pub(crate) requested_lto: Option<LtoRequested>,
    /// Whether effective debuginfo asks for more than line tables (D19).
    pub(crate) asks_more_than_line_tables: bool,
    /// Configured linker name (`-C linker=...` or `-fuse-ld=...`), or `"default"` (D26).
    pub(crate) selected_linker: String,
    /// Crate name from `--crate-name`, if present.
    pub(crate) crate_name: Option<String>,
}

#[derive(Deserialize)]
struct WireCompilerArtifactLine {
    #[serde(rename = "$message_type")]
    message_type: Option<String>,
    artifact: Option<String>,
}

/// Decodes compiler CLI flags, stderr messages, and compiler-generated output and dep-info source paths.
#[must_use]
pub(crate) fn collect_unit_facts(
    args: &[OsString],
    cwd: &Path,
    expected_outputs: &[PathBuf],
    captured_stderr: &[u8],
) -> CompilerUnitFacts {
    let output_paths = discover_unit_outputs(args, cwd, expected_outputs, captured_stderr);
    let source_paths = discover_source_paths(args, cwd, &output_paths);
    let effective_debuginfo = unit_args::unit_debuginfo(args);
    CompilerUnitFacts {
        output_paths,
        source_paths,
        requested_lto: compute_requested_lto(args),
        asks_more_than_line_tables: unit_args::asks_more_than_line_tables(&effective_debuginfo),
        selected_linker: unit_args::selected_linker(args),
        crate_name: unit_args::crate_name(args),
    }
}

fn compute_requested_lto(args: &[OsString]) -> Option<LtoRequested> {
    if !unit_args::needs_codegen(args) {
        return None;
    }
    let string_args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    Some(lto_requested(&string_args))
}

fn discover_unit_outputs(
    args: &[OsString],
    cwd: &Path,
    expected_outputs: &[PathBuf],
    captured_stderr: &[u8],
) -> Vec<PathBuf> {
    let mut set = BTreeSet::new();
    for path in expected_outputs {
        record_existing_file(cwd, path, &mut set);
    }
    for path in decode_stderr_artifacts(captured_stderr) {
        record_existing_file(cwd, &path, &mut set);
    }
    for path in unit_args::explicit_output_paths(args) {
        record_existing_file(cwd, &path, &mut set);
    }
    set.into_iter().collect()
}

fn record_existing_file(cwd: &Path, candidate: &Path, set: &mut BTreeSet<PathBuf>) {
    let resolved = resolve_against(cwd, candidate);
    if resolved.is_file() {
        set.insert(resolved);
    }
}

fn resolve_against(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn decode_stderr_artifacts(captured_stderr: &[u8]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in captured_stderr.split(|byte| *byte == b'\n') {
        if !line.starts_with(b"{") {
            continue;
        }
        if let Ok(parsed) = sonic_rs::from_slice::<WireCompilerArtifactLine>(line)
            && parsed.message_type.as_deref() == Some("artifact")
            && let Some(artifact) = parsed.artifact
        {
            paths.push(PathBuf::from(artifact));
        }
    }
    paths
}

fn discover_source_paths(args: &[OsString], cwd: &Path, outputs: &[PathBuf]) -> Vec<PathBuf> {
    let mut candidates: BTreeSet<PathBuf> = outputs
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "d"))
        .filter_map(|dep_file| fs::read_to_string(dep_file).ok())
        .flat_map(|text| parse_dep_info_sources(&text))
        .map(|dep| resolve_against(cwd, Path::new(&dep)))
        .collect();
    if candidates.is_empty()
        && let Some(primary) = unit_args::primary_source_arg(args)
    {
        candidates.insert(resolve_against(cwd, &primary));
    }
    candidates
        .into_iter()
        .filter(|path| {
            let resolved = path.canonicalize().unwrap_or_else(|_| path.clone());
            !is_secret_path(&resolved)
        })
        .collect()
}

fn parse_dep_info_sources(text: &str) -> Vec<String> {
    let Some(first_rule) = text
        .lines()
        .find(|line| !line.trim().is_empty() && line.contains(": "))
    else {
        return Vec::new();
    };
    let Some((_, deps)) = first_rule.split_once(": ") else {
        return Vec::new();
    };
    split_makefile_words(deps)
}

fn split_makefile_words(deps: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = deps.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&' ') {
            current.push(' ');
            let _ = chars.next();
        } else if ch.is_whitespace() {
            flush_word(&mut words, &mut current);
        } else {
            current.push(ch);
        }
    }
    flush_word(&mut words, &mut current);
    words
}

fn flush_word(words: &mut Vec<String>, current: &mut String) {
    if !current.is_empty() {
        words.push(std::mem::take(current));
    }
}

fn is_secret_path(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|val| val.to_string_lossy()) else {
        return false;
    };
    let ext = path.extension();
    name.starts_with(".env") || ext.is_some_and(|item| item == "pem" || item == "key")
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::decode_stderr_artifacts;

    fn check_decode_stderr_artifacts_extracts_only_artifact_notifications() {
        let stream = br#"{"$message_type":"diagnostic","message":"ok"}
{"$message_type":"artifact","artifact":"/ws/target/debug/demo","emit":"link"}
plain warning line
"#;
        let decoded = decode_stderr_artifacts(stream);
        assert_eq!(decoded, vec![PathBuf::from("/ws/target/debug/demo")]);
    }

    #[test]
    fn decode_stderr_artifacts_extracts_only_artifact_notifications() {
        check_decode_stderr_artifacts_extracts_only_artifact_notifications();
    }
}
