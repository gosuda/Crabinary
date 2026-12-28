//! Predecessor and output path redirection for `Kind::Crate` forced replay
//! (D51).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use super::record::{decode_os, decode_recorded_path, search_dir};
use crate::failure::Failure;

/// Remaps output directories and output files of replayed predecessors while
/// preserving non-replayed external inputs (D51).
#[derive(Default)]
pub(super) struct ReplayMap {
    pub(super) dirs: BTreeMap<PathBuf, Vec<PathBuf>>,
    pub(super) files: BTreeMap<PathBuf, PathBuf>,
}

impl ReplayMap {
    pub(super) fn add_dir(&mut self, original: PathBuf, replayed: PathBuf) {
        let entry = self.dirs.entry(original).or_default();
        if !entry.contains(&replayed) {
            entry.push(replayed);
        }
    }

    pub(super) fn remap_file(&self, original: &Path) -> PathBuf {
        self.files
            .get(original)
            .cloned()
            .unwrap_or_else(|| original.to_path_buf())
    }

    pub(super) fn remap_dirs(&self, original: &Path) -> Vec<PathBuf> {
        let Some(replayed) = self.dirs.get(original) else {
            return vec![original.to_path_buf()];
        };
        let mut all = replayed.clone();
        if !all.iter().any(|dir| dir == original) {
            all.push(original.to_path_buf());
        }
        all
    }
}

/// Redirects output paths of `raw_args` to `priv_dir`, redirects inputs from
/// replayed predecessors via `map`, and returns `(args, needs_codegen)`.
pub(super) fn redirect_args(
    raw_args: &[Vec<u8>],
    priv_dir: &Path,
    map: &ReplayMap,
) -> Result<(Vec<OsString>, bool), Failure> {
    let decoded: Vec<OsString> = raw_args
        .iter()
        .map(|raw| decode_os(raw))
        .collect::<Result<Vec<_>, _>>()?;
    let mut out = Vec::with_capacity(decoded.len());
    let mut emit_values = Vec::new();
    let mut index = 0;
    while index < decoded.len() {
        index += rewrite_one(&decoded, index, priv_dir, map, &mut out, &mut emit_values);
    }
    let needs_codegen = emit_values.is_empty() || emit_values.iter().any(|val| emit_codegen(val));
    Ok((out, needs_codegen))
}

fn emit_codegen(value: &str) -> bool {
    value
        .split(',')
        .map(|entry| entry.split('=').next().unwrap_or_default())
        .any(|kind| !matches!(kind, "metadata" | "dep-info"))
}

fn rewrite_one(
    args: &[OsString],
    index: usize,
    priv_dir: &Path,
    map: &ReplayMap,
    out: &mut Vec<OsString>,
    emits: &mut Vec<String>,
) -> usize {
    let current = &args[index];
    let next = args.get(index + 1);
    let Some(text) = current.to_str() else {
        out.push(current.clone());
        return 1;
    };
    if let Some(step) = rewrite_output_arg(text, next, priv_dir, out, emits) {
        return step;
    }
    if let Some(step) = rewrite_codegen_arg(text, next, priv_dir, out) {
        return step;
    }
    if let Some(step) = rewrite_input_arg(text, next, map, out) {
        return step;
    }
    out.push(current.clone());
    1
}

fn rewrite_output_arg(
    text: &str,
    next: Option<&OsString>,
    priv_dir: &Path,
    out: &mut Vec<OsString>,
    emits: &mut Vec<String>,
) -> Option<usize> {
    if text == "--out-dir" && next.is_some() {
        out.push(OsString::from("--out-dir"));
        out.push(priv_dir.as_os_str().to_os_string());
        return Some(2);
    }
    if text.starts_with("--out-dir=") {
        let mut joined = OsString::from("--out-dir=");
        joined.push(priv_dir.as_os_str());
        out.push(joined);
        return Some(1);
    }
    if text == "-o"
        && let Some(path) = next
    {
        let name = Path::new(path).file_name().unwrap_or(path.as_os_str());
        out.push(OsString::from("-o"));
        out.push(priv_dir.join(name).into_os_string());
        return Some(2);
    }
    rewrite_emit_arg(text, next, priv_dir, out, emits)
}

fn rewrite_emit_arg(
    text: &str,
    next: Option<&OsString>,
    priv_dir: &Path,
    out: &mut Vec<OsString>,
    emits: &mut Vec<String>,
) -> Option<usize> {
    if let Some(spec) = text.strip_prefix("--emit=") {
        emits.push(spec.to_owned());
        out.push(OsString::from(format!(
            "--emit={}",
            redirect_emit_spec(spec, priv_dir)
        )));
        return Some(1);
    }
    if text == "--emit"
        && let Some(spec) = next.and_then(|val| val.to_str())
    {
        emits.push(spec.to_owned());
        out.push(OsString::from("--emit"));
        out.push(OsString::from(redirect_emit_spec(spec, priv_dir)));
        return Some(2);
    }
    None
}

fn redirect_emit_spec(spec: &str, priv_dir: &Path) -> String {
    spec.split(',')
        .map(|part| match part.split_once('=') {
            Some((kind, path)) if !path.is_empty() => {
                let name = Path::new(path)
                    .file_name()
                    .and_then(|n| n.to_str())
                    .unwrap_or("out");
                format!("{kind}={}", priv_dir.join(name).display())
            }
            _ => part.to_owned(),
        })
        .collect::<Vec<_>>()
        .join(",")
}

fn rewrite_codegen_arg(
    text: &str,
    next: Option<&OsString>,
    priv_dir: &Path,
    out: &mut Vec<OsString>,
) -> Option<usize> {
    let inc = priv_dir.join("incremental");
    if matches!(text, "-C" | "--codegen")
        && let Some(val) = next.and_then(|v| v.to_str())
        && val.starts_with("incremental=")
    {
        out.push(OsString::from(text));
        out.push(OsString::from(format!("incremental={}", inc.display())));
        return Some(2);
    }
    if text.starts_with("-Cincremental=") || text.starts_with("--codegen=incremental=") {
        let prefix = if text.starts_with("-C") {
            "-Cincremental="
        } else {
            "--codegen=incremental="
        };
        out.push(OsString::from(format!("{prefix}{}", inc.display())));
        return Some(1);
    }
    None
}

fn rewrite_input_arg(
    text: &str,
    next: Option<&OsString>,
    map: &ReplayMap,
    out: &mut Vec<OsString>,
) -> Option<usize> {
    if text == "--extern"
        && let Some(spec) = next.and_then(|v| v.to_str())
    {
        out.push(OsString::from("--extern"));
        out.push(OsString::from(remap_extern_spec(spec, map)));
        return Some(2);
    }
    if let Some(spec) = text.strip_prefix("--extern=") {
        out.push(OsString::from(format!(
            "--extern={}",
            remap_extern_spec(spec, map)
        )));
        return Some(1);
    }
    rewrite_search_arg(text, next, map, out)
}

fn remap_extern_spec(spec: &str, map: &ReplayMap) -> String {
    let Some((head, path)) = spec.split_once('=') else {
        return spec.to_owned();
    };
    if path.is_empty() {
        return spec.to_owned();
    }
    let mapped = map.remap_file(Path::new(path));
    format!("{head}={}", mapped.display())
}

fn rewrite_search_arg(
    text: &str,
    next: Option<&OsString>,
    map: &ReplayMap,
    out: &mut Vec<OsString>,
) -> Option<usize> {
    if text == "-L"
        && let Some(spec) = next.and_then(|v| v.to_str())
    {
        for mapped in remap_search_specs(spec, map) {
            out.push(OsString::from("-L"));
            out.push(OsString::from(mapped));
        }
        return Some(2);
    }
    if let Some(spec) = text.strip_prefix("-L")
        && !spec.is_empty()
    {
        for mapped in remap_search_specs(spec, map) {
            out.push(OsString::from(format!("-L{mapped}")));
        }
        return Some(1);
    }
    None
}

fn remap_search_specs(spec: &str, map: &ReplayMap) -> Vec<String> {
    let dir = search_dir(spec);
    let prefix = &spec[..spec.len() - dir.len()];
    map.remap_dirs(Path::new(dir))
        .into_iter()
        .map(|mapped| format!("{prefix}{}", mapped.display()))
        .collect()
}

pub(super) fn redirect_env(
    raw_env: &[(Vec<u8>, Vec<u8>)],
    map: &ReplayMap,
) -> Result<Vec<(OsString, OsString)>, Failure> {
    let mut env = Vec::with_capacity(raw_env.len());
    for (raw_key, raw_val) in raw_env {
        let key = decode_os(raw_key)?;
        let val = if key
            .to_str()
            .is_some_and(|name| name.starts_with("CARGO_BIN_EXE_"))
        {
            let orig = decode_recorded_path(raw_val)?;
            map.remap_file(&orig).into_os_string()
        } else {
            decode_os(raw_val)?
        };
        env.push((key, val));
    }
    Ok(env)
}
