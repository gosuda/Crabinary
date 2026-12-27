//! Fallback Cargo `build.target-dir` resolution when `cargo metadata` has no manifest.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::toml::{self, Value};
use super::{
    cli_config_arguments, configuration_files, include_paths, parse_document, paths, single_value,
};

struct TargetDirEntry {
    path: PathBuf,
    cli: bool,
}

pub(in crate::cargo) fn configured_target_dir(args: &[OsString], cwd: &Path) -> Option<PathBuf> {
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
        collect_file_target_dir(&file, false, &mut entries, &mut HashSet::new())?;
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
        return collect_file_target_dir(&candidate, true, entries, seen);
    }
    let doc = parse_document(argument, Path::new("--config"))?;
    collect_doc_target_dir(&doc, cwd, cwd, true, entries, &mut HashSet::new())
}

fn collect_file_target_dir(
    path: &Path,
    cli: bool,
    entries: &mut Vec<TargetDirEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    if !seen.insert(path.to_path_buf()) {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)?;
    let doc = parse_document(&text, path)?;
    let include_base = path.parent().unwrap_or_else(|| Path::new(""));
    let target_base = config_root_dir(include_base);
    collect_doc_target_dir(&doc, include_base, target_base, cli, entries, seen)
}

fn collect_doc_target_dir(
    doc: &[toml::KeyValue],
    include_base: &Path,
    target_base: &Path,
    cli: bool,
    entries: &mut Vec<TargetDirEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let flattened = toml::flatten(doc);
    for include in include_paths(&flattened)? {
        let next = paths::normalize(&include_base.join(include.path));
        if include.optional && !next.exists() {
            continue;
        }
        collect_file_target_dir(&next, cli, entries, seen)?;
    }
    if let Some(Value::String(raw)) = single_value(&flattened, &["build", "target-dir"])? {
        entries.push(TargetDirEntry {
            path: resolve_against(target_base, Path::new(raw)),
            cli,
        });
    }
    Ok(())
}

fn config_root_dir(parent: &Path) -> &Path {
    if parent.file_name().and_then(|n| n.to_str()) == Some(".cargo") {
        parent.parent().unwrap_or(parent)
    } else {
        parent
    }
}

fn resolve_against(base: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        base.join(path)
    }
}
