//! Cargo `build.rustdoc` resolution across `RUSTDOC`, CLI `--config`, `CARGO_BUILD_RUSTDOC`, and `.cargo/config(.toml)`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::toml::{self, Value};
use super::{
    MAX_INCLUDE_DEPTH, cli_config_arguments, configuration_files, file_cycle_key, include_paths,
    parse_document, paths, single_value,
};

struct RustdocEntry {
    executable: OsString,
    cli: bool,
}

/// Resolves Cargo 1.101.0's effective `rustdoc` executable (`RUSTDOC` > `--config build.rustdoc` >
/// `CARGO_BUILD_RUSTDOC` > `.cargo/config(.toml)` `build.rustdoc`).
pub(crate) fn configured_rustdoc(
    args: &[OsString],
    orig_rustdoc: Option<&OsString>,
    cwd: &Path,
    cargo_home: &Path,
) -> io::Result<Option<OsString>> {
    if let Some(env_tool) = orig_rustdoc.filter(|val| !val.is_empty()) {
        return Ok(Some(resolve_executable_os(env_tool, cwd)));
    }
    let mut entries = Vec::new();
    for file in configuration_files(cwd, cargo_home) {
        collect_file_rustdoc(&file, cwd, false, 0, &mut entries, &mut HashSet::new())?;
    }
    let mut seen = HashSet::new();
    for argument in cli_config_arguments(args)? {
        collect_cli_rustdoc(&argument, cwd, &mut entries, &mut seen)?;
    }
    if let Some(cli_entry) = entries.iter().rfind(|entry| entry.cli) {
        return Ok(Some(cli_entry.executable.clone()));
    }
    if let Some(cargo_env) = std::env::var_os("CARGO_BUILD_RUSTDOC").filter(|val| !val.is_empty()) {
        return Ok(Some(resolve_executable_os(&cargo_env, cwd)));
    }
    Ok(entries.pop().map(|entry| entry.executable))
}

fn collect_cli_rustdoc(
    argument: &str,
    cwd: &Path,
    entries: &mut Vec<RustdocEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let candidate = cwd.join(argument);
    if candidate.exists() {
        return collect_file_rustdoc(&candidate, cwd, true, 0, entries, seen);
    }
    let doc = parse_document(argument, Path::new("--config"))?;
    collect_doc_rustdoc(&doc, cwd, cwd, true, 0, entries, &mut HashSet::new())
}

fn collect_file_rustdoc(
    path: &Path,
    cwd: &Path,
    cli: bool,
    depth: usize,
    entries: &mut Vec<RustdocEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    if depth > MAX_INCLUDE_DEPTH || !seen.insert(file_cycle_key(path)) {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)?;
    let doc = parse_document(&text, path)?;
    let include_base = path.parent().unwrap_or_else(|| Path::new(""));
    let value_base = config_definition_root(path, cwd);
    collect_doc_rustdoc(&doc, include_base, value_base, cli, depth, entries, seen)
}

fn collect_doc_rustdoc(
    doc: &[toml::KeyValue],
    include_base: &Path,
    value_base: &Path,
    cli: bool,
    depth: usize,
    entries: &mut Vec<RustdocEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let flattened = toml::flatten(doc);
    for include in include_paths(&flattened)? {
        let next = paths::normalize(&include_base.join(include.path));
        if include.optional && !next.exists() {
            continue;
        }
        collect_file_rustdoc(&next, value_base, cli, depth + 1, entries, seen)?;
    }
    if let Some(Value::String(raw)) = single_value(&flattened, &["build", "rustdoc"])?
        && !raw.is_empty()
    {
        entries.push(RustdocEntry {
            executable: OsString::from(resolve_executable_str(raw, value_base)),
            cli,
        });
    }
    Ok(())
}

pub(super) fn config_definition_root<'a>(path: &'a Path, cwd: &'a Path) -> &'a Path {
    let parent = path.parent().unwrap_or(cwd);
    parent.parent().unwrap_or(parent)
}

pub(super) fn resolve_executable_str(raw: &str, base: &Path) -> String {
    let has_separator = raw.contains('/') || (cfg!(windows) && raw.contains('\\'));
    if !has_separator || Path::new(raw).is_absolute() {
        return raw.to_owned();
    }
    base.join(raw).to_string_lossy().into_owned()
}

fn resolve_executable_os(raw: &OsString, base: &Path) -> OsString {
    let text = raw.to_string_lossy();
    let has_separator = text.contains('/') || (cfg!(windows) && text.contains('\\'));
    if !has_separator || Path::new(raw).is_absolute() {
        return raw.clone();
    }
    base.join(Path::new(raw)).into_os_string()
}
