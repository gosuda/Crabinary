//! Adapter for pinned Rust 1.101.0 stderr JSON messages, output path discovery, dep-info inputs, and linked standard-library archives (D3, D9, D51, D53).

mod link_stdlib;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use platform::artifact::DYNAMIC_LIBRARY_PREFIX;
use serde::Deserialize;

use crate::role::unit_args;

/// Version-independent output, source input, and standard-library facts decoded for one compiled unit.
pub(crate) struct CompilerUnitFacts {
    /// Resolved existing output files produced by the unit.
    pub(crate) output_paths: Vec<PathBuf>,
    /// Resolved non-secret source input files referenced by the unit.
    pub(crate) source_paths: Vec<PathBuf>,
    /// Sorted prebuilt standard-library `.rlib` filenames linked into the unit, when linking.
    pub(crate) linked_stdlib: Option<Vec<String>>,
}

#[derive(Deserialize)]
struct WireCompilerArtifactLine {
    #[serde(rename = "$message_type")]
    message_type: Option<String>,
    artifact: Option<String>,
}

/// Decodes compiler stderr messages, discovers compiler-generated output and dep-info source paths, and queries linked standard-library archives.
#[must_use]
pub(crate) fn collect_unit_facts(
    args: &[OsString],
    cwd: &Path,
    expected_outputs: &[PathBuf],
    captured_stderr: &[u8],
) -> CompilerUnitFacts {
    let output_paths = discover_unit_outputs(args, cwd, expected_outputs, captured_stderr);
    let source_paths = discover_source_paths(args, cwd, &output_paths);
    let linked_stdlib = link_stdlib::query_linked_stdlib(args, cwd);
    CompilerUnitFacts {
        output_paths,
        source_paths,
        linked_stdlib,
    }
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
    if let (Some(dir), Some(crate_name)) = (unit_args::out_dir(args), unit_args::crate_name(args)) {
        let resolved_dir = resolve_against(cwd, &dir);
        let extra = unit_args::extra_filename(args);
        collect_matching_out_dir_files(&resolved_dir, &crate_name, &extra, &mut set);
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

fn collect_matching_out_dir_files(
    dir: &Path,
    crate_name: &str,
    extra: &str,
    set: &mut BTreeSet<PathBuf>,
) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    let stem = format!("{crate_name}{extra}");
    let lib_stem = format!("{DYNAMIC_LIBRARY_PREFIX}{crate_name}{extra}");
    for entry in entries.flatten() {
        let path = entry.path();
        if path
            .file_name()
            .and_then(|name| name.to_str())
            .is_some_and(|name| matches_unit_stem(name, &stem, &lib_stem))
            && path.is_file()
        {
            set.insert(path);
        }
    }
}

fn matches_unit_stem(name: &str, stem: &str, lib_stem: &str) -> bool {
    name == stem
        || name == lib_stem
        || name
            .strip_prefix(stem)
            .is_some_and(|rest| rest.starts_with('.'))
        || name
            .strip_prefix(lib_stem)
            .is_some_and(|rest| rest.starts_with('.'))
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
        .filter(|path| !is_secret_path(path))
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
