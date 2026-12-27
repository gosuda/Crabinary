//! Cargo configuration target resolution for the pre-Cargo gate.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use toml::{KeyValueRef, Value};

mod includes;
mod paths;
mod target_dir;
mod toml;

pub(super) use includes::include_paths;
pub(super) use target_dir::configured_target_dir;

enum TargetEntry {
    One(String, bool),
    Many(Vec<(String, bool)>),
}

enum ConfiguredTarget {
    None,
    One(String, bool),
    Many(Vec<(String, bool)>),
}

pub(crate) struct Include {
    path: PathBuf,
    optional: bool,
}

fn invalid(message: impl Into<String>) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidData, message.into())
}

fn config_file(directory: &Path) -> Option<PathBuf> {
    let plain = directory.join("config");
    if plain.exists() {
        return Some(plain);
    }
    let toml = directory.join("config.toml");
    toml.exists().then_some(toml)
}

fn same_file(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => false,
    }
}

fn configuration_files(cwd: &Path, cargo_home: &Path) -> Vec<PathBuf> {
    let mut high_to_low = Vec::new();
    for directory in cwd.ancestors() {
        if let Some(path) = config_file(&directory.join(".cargo")) {
            high_to_low.push(path);
        }
    }
    let mut low_to_high: Vec<_> = high_to_low.into_iter().rev().collect();
    if let Some(home) = config_file(cargo_home)
        && !low_to_high.iter().any(|path| same_file(path, &home))
    {
        low_to_high.insert(0, home);
    }
    low_to_high
}

fn values_at<'a>(entries: &[KeyValueRef<'a>], key: &[&str]) -> Vec<&'a Value> {
    entries
        .iter()
        .filter(|entry| {
            entry
                .path
                .iter()
                .map(String::as_str)
                .eq(key.iter().copied())
        })
        .map(|entry| entry.value)
        .collect()
}

pub(super) fn single_value<'a>(
    entries: &[KeyValueRef<'a>],
    key: &[&str],
) -> io::Result<Option<&'a Value>> {
    let values = values_at(entries, key);
    if values.len() > 1 {
        return Err(invalid(format!(
            "cargo config key {} is duplicated",
            key.join(".")
        )));
    }
    Ok(values.first().copied())
}

fn target_entry(entries: &[KeyValueRef<'_>], cli: bool) -> io::Result<Option<TargetEntry>> {
    let Some(target) = single_value(entries, &["build", "target"])? else {
        return Ok(None);
    };
    if let Value::String(target) = target {
        return Ok(Some(TargetEntry::One(target.clone(), cli)));
    }
    let Value::Array(targets) = target else {
        return Err(invalid(
            "cargo config build.target is not a string or array",
        ));
    };
    let mut values = Vec::new();
    for target in targets {
        let Value::String(target) = target else {
            return Err(invalid(
                "cargo config build.target array item is not a string",
            ));
        };
        values.push((target.clone(), cli));
    }
    Ok(Some(TargetEntry::Many(values)))
}

fn parse_document(text: &str, source: &Path) -> io::Result<Vec<toml::KeyValue>> {
    toml::parse(text).map_err(|error| {
        invalid(format!(
            "could not parse cargo config {}: {error}",
            source.display()
        ))
    })
}

fn append_document(
    document: &[toml::KeyValue],
    base: &Path,
    cli: bool,
    entries: &mut Vec<TargetEntry>,
    runner: &mut bool,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let flattened = toml::flatten(document);
    *runner |= runner_entry(&flattened);
    for include in includes::include_paths(&flattened)? {
        let path = paths::normalize(&base.join(include.path));
        if include.optional && !path.exists() {
            continue;
        }
        append_file(&path, cli, entries, runner, seen)?;
    }
    if let Some(entry) = target_entry(&flattened, cli)? {
        entries.push(entry);
    }
    Ok(())
}

fn append_file(
    path: &Path,
    cli: bool,
    entries: &mut Vec<TargetEntry>,
    runner: &mut bool,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let identity = path.to_path_buf();
    if !seen.insert(identity) {
        return Err(invalid(format!(
            "cargo config include cycle at {}",
            path.display()
        )));
    }
    let text = std::fs::read_to_string(path)?;
    let document = parse_document(&text, path)?;
    let base = path.parent().unwrap_or_else(|| Path::new(""));
    append_document(&document, base, cli, entries, runner, seen)
}

fn cli_config_arguments(args: &[OsString]) -> io::Result<Vec<String>> {
    let mut configs = Vec::new();
    let scan_len = crate::cargo_1_101::cargo_option_scan_len(args);
    let mut index = 0;
    while index < scan_len {
        let word = args[index].to_str();
        if word == Some("--") {
            break;
        }
        if word == Some("--config") {
            configs.extend(cli_config_value(args, index)?);
            index += 2;
            continue;
        }
        if let Some(value) = word.and_then(|word| word.strip_prefix("--config=")) {
            configs.push(value.to_owned());
        }
        index += 1;
    }
    Ok(configs)
}

fn cli_config_value(args: &[OsString], index: usize) -> io::Result<Option<String>> {
    args.get(index + 1)
        .map(|value| {
            value
                .to_str()
                .ok_or_else(|| invalid("cargo --config value is not Unicode"))
                .map(str::to_owned)
        })
        .transpose()
}

fn append_cli_config(
    argument: &str,
    cwd: &Path,
    entries: &mut Vec<TargetEntry>,
    runner: &mut bool,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    if argument.is_empty() {
        return Err(invalid("cargo --config argument is empty"));
    }
    let path = cwd.join(argument);
    if path.exists() {
        return append_file(&path, true, entries, runner, seen);
    }
    let document = parse_document(argument, Path::new("--config"));
    let document = document?;
    append_document(&document, cwd, true, entries, runner, &mut HashSet::new())
}

fn runner_entry(entries: &[KeyValueRef<'_>]) -> bool {
    entries.iter().any(|entry| {
        entry.path.len() >= 3
            && entry.path.first().is_some_and(|part| part == "target")
            && entry.path.last().is_some_and(|part| part == "runner")
    })
}

fn environment_runner_present() -> bool {
    std::env::vars_os().any(|(key, _)| {
        key.to_string_lossy()
            .strip_prefix("CARGO_TARGET_")
            .is_some_and(|rest| rest.ends_with("_RUNNER"))
    })
}

/// Whether Cargo configuration supplies a target runner that must remain in control of execution.
pub(super) fn configured_runner_present(
    args: &[OsString],
    cwd: &Path,
    cargo_home: &Path,
) -> io::Result<bool> {
    if environment_runner_present() {
        return Ok(true);
    }
    let mut entries = Vec::new();
    let mut runner = false;
    for argument in cli_config_arguments(args)? {
        let mut seen = HashSet::new();
        append_cli_config(&argument, cwd, &mut entries, &mut runner, &mut seen)?;
    }
    for path in configuration_files(cwd, cargo_home) {
        append_file(&path, false, &mut entries, &mut runner, &mut HashSet::new())?;
    }
    Ok(runner)
}

fn resolve_entries(entries: Vec<TargetEntry>) -> io::Result<ConfiguredTarget> {
    let mut string = None;
    let mut array = Vec::new();
    let mut has_string = false;
    let mut has_array = false;
    for entry in entries {
        match entry {
            TargetEntry::One(target, cli) => {
                has_string = true;
                string = Some((target, cli));
            }
            TargetEntry::Many(targets) => {
                has_array = true;
                array.extend(targets);
            }
        }
    }
    if has_string && has_array {
        return Err(invalid(
            "cargo config build.target mixes string and array values",
        ));
    }
    if let Some((target, cli)) = string {
        return Ok(ConfiguredTarget::One(target, cli));
    }
    if has_array {
        return Ok(ConfiguredTarget::Many(array));
    }
    Ok(ConfiguredTarget::None)
}

fn apply_environment(
    configured: ConfiguredTarget,
    environment_target: Option<&OsStr>,
) -> Vec<String> {
    let environment = environment_target.map(|target| target.to_string_lossy().into_owned());
    match configured {
        ConfiguredTarget::Many(targets) => apply_environment_to_many(targets, environment),
        ConfiguredTarget::One(target, cli) => apply_environment_to_one(target, cli, environment),
        ConfiguredTarget::None => environment.into_iter().collect(),
    }
}

fn apply_environment_to_many(
    targets: Vec<(String, bool)>,
    environment: Option<String>,
) -> Vec<String> {
    let Some(environment) = environment else {
        return targets.into_iter().map(|(target, _)| target).collect();
    };
    let environment = environment.split_whitespace().map(str::to_owned);
    targets
        .iter()
        .filter(|(_, cli)| !cli)
        .map(|(target, _)| target.clone())
        .chain(environment)
        .chain(
            targets
                .iter()
                .filter(|(_, cli)| *cli)
                .map(|(target, _)| target.clone()),
        )
        .collect()
}

fn apply_environment_to_one(target: String, cli: bool, environment: Option<String>) -> Vec<String> {
    if cli {
        return vec![target];
    }
    environment.map_or(vec![target], |environment| vec![environment])
}

pub(super) fn configured_targets(
    args: &[OsString],
    environment_target: Option<&OsStr>,
    cwd: &Path,
    cargo_home: &Path,
) -> io::Result<Vec<String>> {
    if environment_target.is_some_and(OsStr::is_empty) {
        return Err(invalid("cargo environment target is empty"));
    }
    let mut entries = Vec::new();
    for path in configuration_files(cwd, cargo_home) {
        append_file(&path, false, &mut entries, &mut false, &mut HashSet::new())?;
    }
    let mut seen = HashSet::new();
    for argument in cli_config_arguments(args)? {
        append_cli_config(&argument, cwd, &mut entries, &mut false, &mut seen)?;
    }
    let configured = resolve_entries(entries)?;
    Ok(apply_environment(configured, environment_target))
}

#[cfg(test)]
mod tests;
