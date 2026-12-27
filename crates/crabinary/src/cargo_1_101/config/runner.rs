//! Cargo `target.<triple>.runner` lookup across CLI `--config`, environment, and `.cargo/config(.toml)`.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::toml::{self, Value};
use super::{
    cli_config_arguments, configuration_files, include_paths, parse_document, paths, single_value,
};

struct RunnerEntry {
    words: Vec<String>,
    cli: bool,
    string_toml: bool,
}

/// Resolves Cargo 1.101.0's configured `target.<triple>.runner` argv prefix and whether any TOML
/// layer declared that key as a string scalar (requiring string-typed `--config` overrides).
pub(crate) fn configured_runner_for_target(
    args: &[OsString],
    triple: &str,
    cwd: &Path,
    cargo_home: &Path,
) -> io::Result<(Vec<String>, bool)> {
    let mut entries = Vec::new();
    for file in configuration_files(cwd, cargo_home) {
        collect_file_runner(&file, triple, false, &mut entries, &mut HashSet::new())?;
    }
    let mut seen = HashSet::new();
    for argument in cli_config_arguments(args)? {
        collect_cli_runner(&argument, triple, cwd, &mut entries, &mut seen)?;
    }
    let string_toml = entries.iter().any(|entry| entry.string_toml);
    if let Some(cli_entry) = entries.iter().rfind(|entry| entry.cli) {
        return Ok((cli_entry.words.clone(), string_toml));
    }
    if let Some(env_words) = environment_runner_for_target(triple) {
        return Ok((env_words, string_toml));
    }
    let words = entries.pop().map_or_default(|entry| entry.words);
    Ok((words, string_toml))
}

fn environment_runner_for_target(triple: &str) -> Option<Vec<String>> {
    let key = format!(
        "CARGO_TARGET_{}_RUNNER",
        triple.to_ascii_uppercase().replace(['-', '.'], "_")
    );
    let raw = std::env::var_os(&key)?;
    let text = raw.to_string_lossy();
    let words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    (!words.is_empty()).then_some(words)
}

fn collect_cli_runner(
    argument: &str,
    triple: &str,
    cwd: &Path,
    entries: &mut Vec<RunnerEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let candidate = cwd.join(argument);
    if candidate.exists() {
        return collect_file_runner(&candidate, triple, true, entries, seen);
    }
    let doc = parse_document(argument, Path::new("--config"))?;
    collect_doc_runner(&doc, triple, cwd, true, entries, &mut HashSet::new())
}

fn collect_file_runner(
    path: &Path,
    triple: &str,
    cli: bool,
    entries: &mut Vec<RunnerEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    if !seen.insert(path.to_path_buf()) {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)?;
    let doc = parse_document(&text, path)?;
    let include_base = path.parent().unwrap_or_else(|| Path::new(""));
    collect_doc_runner(&doc, triple, include_base, cli, entries, seen)
}

fn collect_doc_runner(
    doc: &[toml::KeyValue],
    triple: &str,
    include_base: &Path,
    cli: bool,
    entries: &mut Vec<RunnerEntry>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let flattened = toml::flatten(doc);
    for include in include_paths(&flattened)? {
        let next = paths::normalize(&include_base.join(include.path));
        if include.optional && !next.exists() {
            continue;
        }
        collect_file_runner(&next, triple, cli, entries, seen)?;
    }
    if let Some((words, string_toml)) =
        parse_runner_value(single_value(&flattened, &["target", triple, "runner"])?)
    {
        entries.push(RunnerEntry {
            words,
            cli,
            string_toml,
        });
    }
    Ok(())
}

fn parse_runner_value(val: Option<&Value>) -> Option<(Vec<String>, bool)> {
    match val? {
        Value::String(raw) => Some((raw.split_whitespace().map(str::to_owned).collect(), true)),
        Value::Array(items) => Some((
            items
                .iter()
                .filter_map(|item| match item {
                    Value::String(word) => Some(word.clone()),
                    _ => None,
                })
                .collect(),
            false,
        )),
        _ => None,
    }
}
