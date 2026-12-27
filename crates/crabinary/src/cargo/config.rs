//! Cargo configuration target resolution for the pre-Cargo gate.

use std::collections::HashSet;
use std::ffi::{OsStr, OsString};
use std::io;
use std::path::{Path, PathBuf};

use toml::{KeyValueRef, Value};

mod paths;
mod target_dir;
mod toml;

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

struct Include {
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

fn single_value<'a>(entries: &[KeyValueRef<'a>], key: &[&str]) -> io::Result<Option<&'a Value>> {
    let values = values_at(entries, key);
    if values.len() > 1 {
        return Err(invalid(format!(
            "cargo config key {} is duplicated",
            key.join(".")
        )));
    }
    Ok(values.first().copied())
}

fn table_string<'a>(entries: &'a [(Vec<String>, Value)], key: &str) -> Option<&'a str> {
    entries.iter().find_map(|(path, value)| {
        if path.len() == 1
            && path[0] == key
            && let Value::String(text) = value
        {
            return Some(text.as_str());
        }
        None
    })
}

fn table_boolean(entries: &[(Vec<String>, Value)], key: &str) -> io::Result<Option<bool>> {
    let Some((_, value)) = entries
        .iter()
        .find(|(path, _)| path.len() == 1 && path[0] == key)
    else {
        return Ok(None);
    };
    if let Value::Boolean(value) = value {
        return Ok(Some(*value));
    }
    Err(invalid("cargo config include optional is not a boolean"))
}

fn include_paths(entries: &[KeyValueRef<'_>]) -> io::Result<Vec<Include>> {
    let Some(include) = single_value(entries, &["include"])? else {
        return Ok(Vec::new());
    };
    let Value::Array(items) = include else {
        return Err(invalid("cargo config include is not an array"));
    };
    let mut includes = Vec::new();
    for item in items {
        let (path, optional) = include_item(item)?;
        includes.push(Include {
            path: include_path(path)?,
            optional,
        });
    }
    Ok(includes)
}

fn include_item(item: &Value) -> io::Result<(&str, bool)> {
    if let Value::String(path) = item {
        return Ok((path, false));
    }
    let Value::Table(table) = item else {
        return Err(invalid(
            "cargo config include item is not a string or table",
        ));
    };
    let path = table_string(table, "path")
        .ok_or_else(|| invalid("cargo config include table is missing a string path"))?;
    let optional = table_boolean(table, "optional")?.unwrap_or(false);
    Ok((path, optional))
}

fn include_path(path: &str) -> io::Result<PathBuf> {
    let path = PathBuf::from(path);
    if path.extension() != Some(OsStr::new("toml")) {
        return Err(invalid("cargo config include path does not end in .toml"));
    }
    if let Some(text) = path.to_str() {
        if text.contains(['*', '?', '[', ']']) {
            return Err(invalid("cargo config include path contains a glob pattern"));
        }
        if text.contains(['{', '}']) {
            return Err(invalid(
                "cargo config include path contains template braces",
            ));
        }
    }
    Ok(path)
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
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let flattened = toml::flatten(document);
    for include in include_paths(&flattened)? {
        let path = paths::normalize(&base.join(include.path));
        if include.optional && !path.exists() {
            continue;
        }
        append_file(&path, cli, entries, seen)?;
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
    append_document(&document, base, cli, entries, seen)
}

fn cli_config_arguments(args: &[OsString]) -> io::Result<Vec<String>> {
    let mut configs = Vec::new();
    let mut index = 0;
    while index < args.len() {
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
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    if argument.is_empty() {
        return Err(invalid("cargo --config argument is empty"));
    }
    let path = cwd.join(argument);
    if path.exists() {
        return append_file(&path, true, entries, seen);
    }
    let document = parse_document(argument, Path::new("--config"));
    let document = document?;
    append_document(&document, cwd, true, entries, &mut HashSet::new())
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
        append_file(&path, false, &mut entries, &mut HashSet::new())?;
    }
    let mut seen = HashSet::new();
    for argument in cli_config_arguments(args)? {
        append_cli_config(&argument, cwd, &mut entries, &mut seen)?;
    }
    let configured = resolve_entries(entries)?;
    Ok(apply_environment(configured, environment_target))
}

#[cfg(test)]
mod tests;
