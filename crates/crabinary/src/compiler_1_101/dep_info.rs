//! Rust 1.101.0 dep-info grammar and output-path derivation (D51).

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

/// Sources named on the first dep-info rule, with escaped spaces unescaped.
pub(crate) fn first_rule_sources(text: &str) -> Vec<String> {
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

/// Source named by one empty dep-info rule. Only spaces are escaped in
/// input paths; the output targets are unescaped.
pub(crate) fn empty_rule_source(line: &str) -> Option<Cow<'_, str>> {
    let path = line.strip_suffix(':')?;
    if path.contains(": ") || path.starts_with("# env-dep:") {
        return None;
    }
    Some(if path.contains("\\ ") {
        Cow::Owned(path.replace("\\ ", " "))
    } else {
        Cow::Borrowed(path)
    })
}

/// Rewrites staged dep-info targets from the private directory to the
/// public one, drops the separator line after a self-rule, and leaves
/// `# env-dep:` lines unchanged.
pub(crate) fn rebase_dep_info(text: &str, tag: &str, omit: Option<&str>) -> String {
    let mut rebased = String::with_capacity(text.len());
    let component = format!("{tag}{}", std::path::MAIN_SEPARATOR);
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let Some((target, _)) = line.rsplit_once(": ") else {
            rebased.push_str(line);
            continue;
        };
        if Some(target) == omit {
            lines.next_if_eq(&"\n");
            continue;
        }
        if let Some((prefix, _)) = target.rsplit_once(&component)
            && (prefix.is_empty() || prefix.ends_with(std::path::is_separator))
            && !line.starts_with("# env-dep:")
        {
            rebased.push_str(prefix);
            rebased.push_str(&line[prefix.len() + component.len()..]);
        } else {
            rebased.push_str(line);
        }
    }
    rebased
}

/// The `-o` path when exactly one unnamed `--emit` output follows it.
pub(crate) fn single_output<'a>(
    output: Option<&'a str>,
    outputs: &BTreeMap<&'a str, Option<&'a str>>,
) -> Option<&'a str> {
    output.filter(|_| outputs.values().filter(|path| path.is_none()).count() == 1)
}

/// Whether a non-dep-info output also claims stdout.
pub(crate) fn another_stdout(outputs: &BTreeMap<&str, Option<&str>>, single: Option<&str>) -> bool {
    outputs
        .iter()
        .any(|(&kind, path)| kind != "dep-info" && path.or(single) == Some("-"))
}

/// The output options of one compiler invocation.
pub(crate) struct PublicPath<'a> {
    pub(crate) outputs: &'a BTreeMap<&'a str, Option<&'a str>>,
    pub(crate) dash_o: Option<&'a str>,
    pub(crate) out_dir: Option<&'a str>,
    pub(crate) crate_name: Option<&'a str>,
    pub(crate) extra_filename: &'a str,
}

/// The public dep-info path named by the finalized arguments, or the
/// unnamed dependency file derived in the effective output directory.
pub(crate) fn public_dep_info_path(path: &PublicPath<'_>) -> Result<PathBuf, PathBuf> {
    let outputs = path.outputs;
    let single = single_output(path.dash_o, outputs);
    let dep_info = outputs.get("dep-info").ok_or_else(|| PathBuf::from("-"))?;
    if let Some(path) = dep_info.or(single) {
        return Ok(PathBuf::from(path));
    }
    let (directory, stem) = match path.dash_o {
        Some(path) => {
            let path = Path::new(path);
            (
                path.parent(),
                path.file_stem().and_then(|name| name.to_str()),
            )
        }
        None => (path.out_dir.map(Path::new), path.crate_name),
    };
    let directory = directory.ok_or_else(|| PathBuf::from("."))?;
    let suffix = format!("{}.d", path.extra_filename);
    derived_dep_info_file(directory, stem, &suffix, outputs).map_err(|_| directory.to_owned())
}

/// Without an explicit crate name, rustc may take the stem from a crate
/// attribute. Only the unnamed dependency file gets this suffix in the
/// effective output directory; explicitly named outputs can use any suffix.
fn derived_dep_info_file(
    directory: &Path,
    stem: Option<&str>,
    suffix: &str,
    outputs: &BTreeMap<&str, Option<&str>>,
) -> io::Result<PathBuf> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(base) = name.to_str().and_then(|name| name.strip_suffix(suffix)) else {
            continue;
        };
        if stem.is_some_and(|stem| stem != base) {
            continue;
        }
        let path = entry.path();
        if !explicit_output(&path, outputs)? {
            return Ok(path);
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

fn explicit_output(path: &Path, outputs: &BTreeMap<&str, Option<&str>>) -> io::Result<bool> {
    for named in outputs.values().flatten().map(Path::new) {
        if named.file_name() == path.file_name() && named.canonicalize()? == path.canonicalize()? {
            return Ok(true);
        }
    }
    Ok(false)
}
