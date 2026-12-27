//! Output file and non-secret source input discovery for S1 unit receipts (D51).

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use platform::artifact::{DYNAMIC_LIBRARY_PREFIX, FileIdentity, file_identity};
use receipt::digest::Digest;
use receipt::snapshot::{Saved, Snapshot};
use serde::Deserialize;

use crate::role::unit_args;

#[derive(Deserialize)]
struct RustcArtifactLine {
    #[serde(rename = "$message_type")]
    message_type: Option<String>,
    artifact: Option<String>,
}

pub(super) struct IndexedOutput {
    pub relative_path: String,
    pub digest: Digest,
    pub identity: FileIdentity,
}

pub(super) fn hash_and_stat_outputs(
    paths: &[PathBuf],
    target_dir: Option<&Path>,
    receipts_dir: &Path,
) -> Result<Vec<IndexedOutput>, PathBuf> {
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let bytes = fs::read(path).map_err(|_| receipts_dir.to_path_buf())?;
        let meta = fs::metadata(path).map_err(|_| receipts_dir.to_path_buf())?;
        let identity = file_identity(&meta).map_err(|_| receipts_dir.to_path_buf())?;
        items.push(IndexedOutput {
            relative_path: relative_output_path(path, target_dir),
            digest: Digest::of(&bytes),
            identity,
        });
    }
    items.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    Ok(items)
}

fn relative_output_path(path: &Path, target_dir: Option<&Path>) -> String {
    if let Some(root) = target_dir {
        if let Ok(rel) = path.strip_prefix(root) {
            return rel.to_string_lossy().into_owned();
        }
        if let (Ok(canon_path), Ok(canon_root)) = (path.canonicalize(), root.canonicalize())
            && let Ok(rel) = canon_path.strip_prefix(&canon_root)
        {
            return rel.to_string_lossy().into_owned();
        }
    }
    path.to_string_lossy().into_owned()
}

pub(super) fn discover_unit_outputs(
    args: &[OsString],
    cwd: &Path,
    expected_outputs: &[PathBuf],
    captured_stderr: &[u8],
) -> Vec<PathBuf> {
    let mut set = BTreeSet::new();
    for path in expected_outputs {
        record_existing_file(cwd, path, &mut set);
    }
    for path in stderr_artifact_paths(captured_stderr) {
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

fn stderr_artifact_paths(captured_stderr: &[u8]) -> Vec<PathBuf> {
    let mut paths = Vec::new();
    for line in captured_stderr.split(|byte| *byte == b'\n') {
        if !line.starts_with(b"{") {
            continue;
        }
        if let Ok(parsed) = sonic_rs::from_slice::<RustcArtifactLine>(line)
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
            .and_then(|n| n.to_str())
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

pub(super) fn collect_input_snapshots(
    args: &[OsString],
    cwd: &Path,
    outputs: &[PathBuf],
) -> Vec<Snapshot<Saved>> {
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
        .filter_map(|path| {
            let bytes = fs::read(&path).ok()?;
            Some(Snapshot::new(
                path.to_string_lossy().into_owned(),
                Digest::of(&bytes),
            ))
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
