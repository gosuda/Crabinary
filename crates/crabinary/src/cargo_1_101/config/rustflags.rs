//! Cargo 1.101.0 two-step target `rustflags` and `rustc --print=cfg` probe sequence.

use std::collections::{BTreeSet, HashSet};
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};

use super::cfg_expr::TargetCfgFacts;
use super::toml::{self, KeyValueRef, Value};
use super::{
    MAX_INCLUDE_DEPTH, cli_config_arguments, configuration_files, file_cycle_key, include_paths,
    parse_document, paths,
};

#[derive(Clone, PartialEq, Eq)]
enum FlagScope {
    Build,
    Target(String),
}

#[derive(Clone)]
struct RawFlagLayer {
    scope: FlagScope,
    words: Vec<String>,
    is_array: bool,
    cli: bool,
}

pub(super) fn resolve_target_cfg_facts(
    args: &[OsString],
    triple: &str,
    cwd: &Path,
    cargo_home: &Path,
) -> TargetCfgFacts {
    if let Some(env_override) = global_env_rustflags() {
        return TargetCfgFacts::query(triple, &env_override);
    }
    let layers = collect_config_flag_layers(args, cwd, cargo_home).unwrap_or_default();
    probe_two_step_cfg_facts(triple, &layers)
}

fn global_env_rustflags() -> Option<Vec<String>> {
    if let Some(encoded) = std::env::var_os("CARGO_ENCODED_RUSTFLAGS") {
        let text = encoded.to_string_lossy();
        let flags = if text.is_empty() {
            Vec::new()
        } else {
            text.split('\x1f').map(str::to_owned).collect()
        };
        return Some(flags);
    }
    std::env::var_os("RUSTFLAGS").map(|plain| split_ws(&plain.to_string_lossy()))
}

fn collect_config_flag_layers(
    args: &[OsString],
    cwd: &Path,
    cargo_home: &Path,
) -> io::Result<Vec<RawFlagLayer>> {
    let mut layers = Vec::new();
    for file in configuration_files(cwd, cargo_home) {
        collect_file_flags(&file, false, 0, &mut layers, &mut HashSet::new())?;
    }
    let mut seen = HashSet::new();
    for argument in cli_config_arguments(args)? {
        collect_cli_flags(&argument, cwd, &mut layers, &mut seen)?;
    }
    Ok(layers)
}

fn probe_two_step_cfg_facts(triple: &str, layers: &[RawFlagLayer]) -> TargetCfgFacts {
    let env_key = format!(
        "CARGO_TARGET_{}_RUSTFLAGS",
        triple.to_ascii_uppercase().replace(['-', '.'], "_")
    );
    let exact = resolve_scope_flags(
        layers,
        &FlagScope::Target(triple.to_owned()),
        env_words(&env_key),
    );
    let build = resolve_scope_flags(
        layers,
        &FlagScope::Build,
        env_words("CARGO_BUILD_RUSTFLAGS"),
    )
    .unwrap_or_default();
    let initial_flags = exact.clone().unwrap_or_else(|| build.clone());
    let initial_facts = TargetCfgFacts::query(triple, &initial_flags);
    let cfg_keys = sorted_cfg_flag_keys(layers);
    if cfg_keys.is_empty() {
        return initial_facts;
    }
    let final_flags = resolve_conditional_flags(&initial_facts, exact, build, &cfg_keys, layers);
    if final_flags == initial_flags {
        initial_facts
    } else {
        TargetCfgFacts::query(triple, &final_flags)
    }
}

fn resolve_conditional_flags(
    initial_facts: &TargetCfgFacts,
    exact: Option<Vec<String>>,
    build: Vec<String>,
    cfg_keys: &BTreeSet<String>,
    layers: &[RawFlagLayer],
) -> Vec<String> {
    let mut matched_any = exact.is_some();
    let mut combined = exact.unwrap_or_default();
    for key in cfg_keys {
        if initial_facts.matches_table_key(key)
            && let Some(words) = resolve_scope_flags(layers, &FlagScope::Target(key.clone()), None)
        {
            matched_any = true;
            combined.extend(words);
        }
    }
    if matched_any { combined } else { build }
}

fn sorted_cfg_flag_keys(layers: &[RawFlagLayer]) -> BTreeSet<String> {
    let mut keys = BTreeSet::new();
    for layer in layers {
        if let FlagScope::Target(key) = &layer.scope
            && key.trim().starts_with("cfg(")
        {
            keys.insert(key.clone());
        }
    }
    keys
}

fn resolve_scope_flags(
    layers: &[RawFlagLayer],
    scope: &FlagScope,
    env: Option<Vec<String>>,
) -> Option<Vec<String>> {
    let scoped: Vec<&RawFlagLayer> = layers.iter().filter(|item| &item.scope == scope).collect();
    if scoped.is_empty() {
        return env;
    }
    if scoped.iter().any(|item| item.is_array) {
        return Some(merge_array_flag_layers(&scoped, env));
    }
    if let Some(cli_layer) = scoped.iter().rfind(|item| item.cli) {
        return Some(cli_layer.words.clone());
    }
    env.or_else(|| scoped.last().map(|item| item.words.clone()))
}

fn merge_array_flag_layers(scoped: &[&RawFlagLayer], env: Option<Vec<String>>) -> Vec<String> {
    let mut out = Vec::new();
    for layer in scoped.iter().filter(|item| !item.cli) {
        out.extend(layer.words.iter().cloned());
    }
    if let Some(words) = env {
        out.extend(words);
    }
    for layer in scoped.iter().filter(|item| item.cli) {
        out.extend(layer.words.iter().cloned());
    }
    out
}

fn collect_cli_flags(
    argument: &str,
    cwd: &Path,
    layers: &mut Vec<RawFlagLayer>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let candidate = cwd.join(argument);
    if candidate.exists() {
        return collect_file_flags(&candidate, true, 0, layers, seen);
    }
    let doc = parse_document(argument, Path::new("--config"))?;
    collect_doc_flags(&doc, cwd, true, 0, layers, &mut HashSet::new())
}

fn collect_file_flags(
    path: &Path,
    cli: bool,
    depth: usize,
    layers: &mut Vec<RawFlagLayer>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    if depth > MAX_INCLUDE_DEPTH || !seen.insert(file_cycle_key(path)) {
        return Ok(());
    }
    let text = std::fs::read_to_string(path)?;
    let doc = parse_document(&text, path)?;
    let include_base = path.parent().unwrap_or_else(|| Path::new(""));
    collect_doc_flags(&doc, include_base, cli, depth, layers, seen)
}

fn collect_doc_flags(
    doc: &[toml::KeyValue],
    include_base: &Path,
    cli: bool,
    depth: usize,
    layers: &mut Vec<RawFlagLayer>,
    seen: &mut HashSet<PathBuf>,
) -> io::Result<()> {
    let flattened = toml::flatten(doc);
    for include in include_paths(&flattened)? {
        let next = paths::normalize(&include_base.join(include.path));
        if include.optional && !next.exists() {
            continue;
        }
        collect_file_flags(&next, cli, depth + 1, layers, seen)?;
    }
    for entry in &flattened {
        if let Some(layer) = flag_layer_from_entry(entry, cli) {
            layers.push(layer);
        }
    }
    Ok(())
}

fn flag_layer_from_entry(entry: &KeyValueRef<'_>, cli: bool) -> Option<RawFlagLayer> {
    let scope = match entry.path.as_slice() {
        [first, second] if first == "build" && second == "rustflags" => FlagScope::Build,
        [first, key, third] if first == "target" && third == "rustflags" => {
            FlagScope::Target(key.clone())
        }
        _ => return None,
    };
    let (words, is_array) = parse_flag_value(entry.value)?;
    Some(RawFlagLayer {
        scope,
        words,
        is_array,
        cli,
    })
}

fn parse_flag_value(val: &Value) -> Option<(Vec<String>, bool)> {
    match val {
        Value::String(raw) => Some((split_ws(raw), false)),
        Value::Array(items) => items
            .iter()
            .map(as_string_value)
            .collect::<Option<Vec<_>>>()
            .map(|out| (out, true)),
        _ => None,
    }
}

fn as_string_value(val: &Value) -> Option<String> {
    match val {
        Value::String(word) => Some(word.clone()),
        _ => None,
    }
}

fn env_words(name: &str) -> Option<Vec<String>> {
    let raw = std::env::var_os(name)?;
    Some(split_ws(&raw.to_string_lossy()))
}

fn split_ws(text: &str) -> Vec<String> {
    text.split_whitespace().map(str::to_owned).collect()
}
