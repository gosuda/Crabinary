//! Fallback Cargo `build.target-dir` resolution when `cargo metadata` has no manifest.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::rustdoc::config_definition_root;
use super::toml::{self, Value};
use super::{
    MAX_INCLUDE_DEPTH, cli_config_arguments, configuration_files, file_cycle_key, include_paths,
    parse_document, paths, single_value,
};

struct TargetDirEntry {
    path: PathBuf,
    cli: bool,
}

pub(crate) fn configured_target_dir(args: &[OsString], cwd: &Path) -> Option<PathBuf> {
    let cargo_home = platform::artifact::cargo_home().ok()?;
    resolve_configured_target_dir(args, cwd, &cargo_home).ok()?
}

fn resolve_configured_target_dir(
    args: &[OsString],
    cwd: &Path,
    cargo_home: &Path,
) -> io::Result<Option<PathBuf>> {
    let mut entries = Vec::new();
    for file in configuration_files(cwd, cargo_home) {
        collect_file_target_dir(&file, cwd, false, 0, &mut entries, &mut HashSet::new())?;
    }
    let mut seen = HashSet::new();
    for argument in cli_config_arguments(args)? {
        collect_cli_target_dir(&argument, cwd, &mut entries, &mut seen)?;
    }
    if let Some(cli_entry) = entries.iter().rfind(|entry| entry.cli) {
        return Ok(Some(cli_entry.path.clone()));
    }
    if let Some(env_dir) = env_target_dir(cwd) {
        return Ok(Some(env_dir));
    }
    Ok(entries.pop().map(|entry| entry.path))
}

fn env_target_dir(cwd: &Path) -> Option<PathBuf> {
    for name in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"] {
        if let Some(val) = std::env::var_os(name).filter(|v| !v.is_empty()) {
            return Some(resolve_against(cwd, Path::new(&val)));
        }
    }
    None
}

fn collect_cli_target_dir(
    argument: &str,
    cwd: &Path,
    entries: &mut Vec<TargetDirEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let candidate = cwd.join(argument);
    if candidate.exists() {
        return collect_file_target_dir(&candidate, cwd, true, 0, entries, seen);
    }
    let doc = parse_document(argument, Path::new("--config"))?;
    collect_doc_target_dir(&doc, cwd, cwd, true, 0, entries, &mut HashSet::new())
}

fn collect_file_target_dir(
    path: &Path,
    cwd: &Path,
    cli: bool,
    depth: usize,
    entries: &mut Vec<TargetDirEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    if depth > MAX_INCLUDE_DEPTH || !seen.insert(file_cycle_key(path)) {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)?;
    let doc = parse_document(&text, path)?;
    let include_base = path.parent().unwrap_or_else(|| Path::new(""));
    let target_base = config_definition_root(path, cwd);
    collect_doc_target_dir(&doc, include_base, target_base, cli, depth, entries, seen)
}

fn collect_doc_target_dir(
    doc: &[toml::KeyValue],
    include_base: &Path,
    target_base: &Path,
    cli: bool,
    depth: usize,
    entries: &mut Vec<TargetDirEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let flattened = toml::flatten(doc);
    for include in include_paths(&flattened)? {
        let next = paths::normalize(&include_base.join(include.path));
        if include.optional && !next.exists() {
            continue;
        }
        collect_file_target_dir(&next, target_base, cli, depth + 1, entries, seen)?;
    }
    if let Some(Value::String(raw)) = single_value(&flattened, &["build", "target-dir"])? {
        entries.push(TargetDirEntry {
            path: resolve_against(target_base, Path::new(raw)),
            cli,
        });
    }
    Ok(())
}

fn resolve_against(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}
