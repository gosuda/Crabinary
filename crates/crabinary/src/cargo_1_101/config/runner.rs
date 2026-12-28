//! Cargo `target.<triple>.runner` and `target.'cfg(...)'.runner` lookup across CLI `--config`,
//! environment, and `.cargo/config(.toml)`.

use std::collections::{BTreeMap, HashSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::rustdoc::{config_definition_root, resolve_executable_str};
use super::rustflags::resolve_target_cfg_facts;
use super::toml::{self, KeyValueRef, Value};
use super::{
    MAX_INCLUDE_DEPTH, cli_config_arguments, configuration_files, file_cycle_key, include_paths,
    parse_document, paths,
};

/// Effective Cargo runner resolution for one target triple.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum ResolvedRunner {
    /// Zero or more resolved runner argv words, plus whether any TOML layer defined the exact
    /// `target.<triple>.runner` key as a string scalar.
    Selected {
        words: Vec<String>,
        exact_string_toml: bool,
    },
    /// Two or more distinct `target.'cfg(...)'.runner` tables matched `triple` with no exact
    /// `target.<triple>.runner` override.
    AmbiguousCfg,
}

#[derive(Clone)]
struct RawRunnerLayer {
    key: String,
    words: Vec<String>,
    cli: bool,
    string_toml: bool,
}

struct RunnerContext<'a> {
    args: &'a [OsString],
    triple: &'a str,
    cwd: &'a Path,
    cargo_home: &'a Path,
}

/// Resolves Cargo 1.101.0's effective `target.<triple>.runner` (or matching `target.'cfg(...)'.runner`).
pub(crate) fn configured_runner_for_target(
    args: &[OsString],
    triple: &str,
    cwd: &Path,
    cargo_home: &Path,
) -> io::Result<ResolvedRunner> {
    let mut layers = Vec::new();
    for file in configuration_files(cwd, cargo_home) {
        collect_file_runners(&file, cwd, false, 0, &mut layers, &mut HashSet::new())?;
    }
    let mut seen = HashSet::new();
    for argument in cli_config_arguments(args)? {
        collect_cli_runners(&argument, cwd, &mut layers, &mut seen)?;
    }
    let ctx = RunnerContext {
        args,
        triple,
        cwd,
        cargo_home,
    };
    Ok(select_effective_runner(&ctx, &layers))
}

fn select_effective_runner(ctx: &RunnerContext<'_>, layers: &[RawRunnerLayer]) -> ResolvedRunner {
    let exact_string_toml = layers
        .iter()
        .any(|layer| layer.key == ctx.triple && layer.string_toml);
    let merged = merge_layers_with_env(ctx.triple, ctx.cwd, layers);
    if let Some(words) = merged.get(ctx.triple) {
        return ResolvedRunner::Selected {
            words: words.clone(),
            exact_string_toml,
        };
    }
    select_cfg_runner(ctx, exact_string_toml, &merged)
}

fn merge_layers_with_env(
    triple: &str,
    cwd: &Path,
    layers: &[RawRunnerLayer],
) -> BTreeMap<String, Vec<String>> {
    let mut merged = BTreeMap::new();
    for layer in layers.iter().filter(|layer| !layer.cli) {
        merged.insert(layer.key.clone(), layer.words.clone());
    }
    if let Some(env_words) = environment_runner_for_target(triple, cwd) {
        merged.insert(triple.to_owned(), env_words);
    }
    for layer in layers.iter().filter(|layer| layer.cli) {
        merged.insert(layer.key.clone(), layer.words.clone());
    }
    merged
}

fn select_cfg_runner(
    ctx: &RunnerContext<'_>,
    exact_string_toml: bool,
    merged: &BTreeMap<String, Vec<String>>,
) -> ResolvedRunner {
    let has_cfg_candidates = merged
        .iter()
        .any(|(key, words)| key.trim().starts_with("cfg(") && !words.is_empty());
    if !has_cfg_candidates {
        return ResolvedRunner::Selected {
            words: Vec::new(),
            exact_string_toml,
        };
    }
    let facts = resolve_target_cfg_facts(ctx.args, ctx.triple, ctx.cwd, ctx.cargo_home);
    let mut matched: Vec<&Vec<String>> = merged
        .iter()
        .filter(|(key, words)| !words.is_empty() && facts.matches_table_key(key))
        .map(|(_, words)| words)
        .collect();
    match matched.len() {
        0 => ResolvedRunner::Selected {
            words: Vec::new(),
            exact_string_toml,
        },
        1 => ResolvedRunner::Selected {
            words: matched.pop().cloned().unwrap_or_default(),
            exact_string_toml,
        },
        _ => ResolvedRunner::AmbiguousCfg,
    }
}

fn environment_runner_for_target(triple: &str, cwd: &Path) -> Option<Vec<String>> {
    let key = format!(
        "CARGO_TARGET_{}_RUNNER",
        triple.to_ascii_uppercase().replace(['-', '.'], "_")
    );
    let raw = std::env::var_os(&key)?;
    let text = raw.to_string_lossy();
    let mut words: Vec<String> = text.split_whitespace().map(str::to_owned).collect();
    if words.is_empty() {
        return None;
    }
    words[0] = resolve_executable_str(&words[0], cwd);
    Some(words)
}

fn collect_cli_runners(
    argument: &str,
    cwd: &Path,
    layers: &mut Vec<RawRunnerLayer>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let candidate = cwd.join(argument);
    if candidate.exists() {
        return collect_file_runners(&candidate, cwd, true, 0, layers, seen);
    }
    let doc = parse_document(argument, Path::new("--config"))?;
    collect_doc_runners(&doc, cwd, cwd, true, 0, layers, &mut HashSet::new())
}

fn collect_file_runners(
    path: &Path,
    cwd: &Path,
    cli: bool,
    depth: usize,
    layers: &mut Vec<RawRunnerLayer>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    if depth > MAX_INCLUDE_DEPTH || !seen.insert(file_cycle_key(path)) {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)?;
    let doc = parse_document(&text, path)?;
    let include_base = path.parent().unwrap_or_else(|| Path::new(""));
    let value_base = config_definition_root(path, cwd);
    collect_doc_runners(&doc, include_base, value_base, cli, depth, layers, seen)
}

fn collect_doc_runners(
    doc: &[toml::KeyValue],
    include_base: &Path,
    value_base: &Path,
    cli: bool,
    depth: usize,
    layers: &mut Vec<RawRunnerLayer>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let flattened = toml::flatten(doc);
    for include in include_paths(&flattened)? {
        let next = paths::normalize(&include_base.join(include.path));
        if include.optional && !next.exists() {
            continue;
        }
        collect_file_runners(&next, value_base, cli, depth + 1, layers, seen)?;
    }
    append_target_runners(&flattened, value_base, cli, layers);
    Ok(())
}

fn append_target_runners(
    flattened: &[KeyValueRef<'_>],
    value_base: &Path,
    cli: bool,
    layers: &mut Vec<RawRunnerLayer>,
) {
    for entry in flattened {
        if let Some(layer) = runner_layer_from_entry(entry, value_base, cli) {
            layers.push(layer);
        }
    }
}

fn runner_layer_from_entry(
    entry: &KeyValueRef<'_>,
    value_base: &Path,
    cli: bool,
) -> Option<RawRunnerLayer> {
    if entry.path.len() != 3 || entry.path[0] != "target" || entry.path[2] != "runner" {
        return None;
    }
    let (mut words, string_toml) = parse_runner_value(entry.value)?;
    if let Some(first) = words.first_mut().filter(|word| !word.is_empty()) {
        *first = resolve_executable_str(first, value_base);
    }
    Some(RawRunnerLayer {
        key: entry.path[1].clone(),
        words,
        cli,
        string_toml,
    })
}

fn parse_runner_value(val: &Value) -> Option<(Vec<String>, bool)> {
    match val {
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
