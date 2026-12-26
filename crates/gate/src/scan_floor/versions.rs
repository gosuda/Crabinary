//! A changed source of a capability owner raises its stage version (D38).

use std::cmp::Ordering;
use std::collections::BTreeSet;
use std::path::Path;

use toml::{Table, Value};

use super::{Finding, git, source};
use crate::failure::Failure;

/// Crates of the eight stages and the three tools.
const OWNERS: [&str; 11] = [
    "syntax",
    "resolve",
    "typing",
    "body",
    "instantiate",
    "generate",
    "assemble",
    "runner",
    "format",
    "lint",
    "doc",
];
/// Adapter sources that do not feed instance bodies.
const ADAPTER_EXEMPT: [&str; 6] = [
    "project_b1.rs",
    "project_b2.rs",
    "project_b3.rs",
    "project_b4.rs",
    "expander.rs",
    "borrow_driver.rs",
];

pub(super) fn check(root: &Path, findings: &mut Vec<Finding>) -> Result<(), Failure> {
    let changed = changed(root)?;
    let mut needed: BTreeSet<(&str, &str)> = BTreeSet::new();
    for path in changed.lines() {
        needed.extend(rules(path));
    }
    for (owner, rule) in needed {
        let manifest = format!("crates/{owner}/Cargo.toml");
        let Some(base) = base_version(root, owner, &manifest)? else {
            continue;
        };
        let text = source::text(root, &manifest)
            .map_err(|e| Failure::tool(format!("working tree copy: {}", e.message)))?;
        let now = version(&text, &manifest, "working tree")?;
        if compare(&now, &base) != Ordering::Greater {
            let message = format!("{owner} version does not exceed {} ({rule})", git::BASE);
            findings.push(Finding::new("stage-version", &manifest, 1, message));
        }
    }
    Ok(())
}

/// Tracked changes since the merge base and untracked sources.
fn changed(root: &Path) -> Result<String, Failure> {
    let mut paths = git::run(
        root,
        &[
            "diff",
            "--name-only",
            "--no-renames",
            "--merge-base",
            git::BASE,
        ],
    )?;
    paths.push_str(&git::run(
        root,
        &[
            "ls-files",
            "--others",
            "--exclude-standard",
            "--",
            "crates/",
        ],
    )?);
    Ok(paths)
}

/// The owners whose version a changed path requires to rise.
fn rules(path: &str) -> Vec<(&'static str, &'static str)> {
    let Some((name, file)) = path
        .strip_prefix("crates/")
        .and_then(|rest| rest.split_once("/src/"))
    else {
        return Vec::new();
    };
    let mut found: Vec<_> = OWNERS
        .iter()
        .filter(|&&owner| owner == name)
        .map(|&owner| (owner, "own sources"))
        .collect();
    let feeds =
        name == "instance" || (name == "reference_1_100" && !ADAPTER_EXEMPT.contains(&file));
    if feeds {
        found.push(("generate", "instance body producers"));
    }
    found
}

/// The base version, or `None` if the base does not hold the crate.
fn base_version(root: &Path, owner: &str, manifest: &str) -> Result<Option<Semver>, Failure> {
    if !git::holds(root, &format!("crates/{owner}"))? {
        return Ok(None);
    }
    let text = git::show(root, manifest)?
        .ok_or_else(|| Failure::tool(format!("{manifest}: missing at {}", git::BASE)))?;
    version(&text, manifest, git::BASE).map(Some)
}

struct Semver {
    core: [String; 3],
    pre: Vec<String>,
}

fn version(text: &str, path: &str, copy: &str) -> Result<Semver, Failure> {
    let failure = || Failure::tool(format!("{path} ({copy}): no literal [package].version"));
    let table: Table = toml::from_str(text).map_err(|_| failure())?;
    table
        .get("package")
        .and_then(|package| package.get("version"))
        .and_then(Value::as_str)
        .and_then(semver)
        .ok_or_else(failure)
}

fn semver(text: &str) -> Option<Semver> {
    let version = strip_build(text)?;
    let (core, pre) = match version.split_once('-') {
        Some((core, pre)) => (core, parse_prerelease(pre)?),
        None => (version, Vec::new()),
    };
    Some(Semver {
        core: parse_core(core)?,
        pre,
    })
}

fn strip_build(text: &str) -> Option<&str> {
    match text.split_once('+') {
        Some((version, build)) => build.split('.').all(is_identifier).then_some(version),
        None => Some(text),
    }
}

fn parse_core(text: &str) -> Option<[String; 3]> {
    let parts = text
        .split('.')
        .map(numeric_part)
        .collect::<Option<Vec<_>>>()?;
    parts.try_into().ok()
}

fn numeric_part(text: &str) -> Option<String> {
    is_numeric(text).then(|| text.to_owned())
}

fn parse_prerelease(text: &str) -> Option<Vec<String>> {
    text.split('.')
        .map(|id| {
            let valid = is_identifier(id) && (!is_digits(id) || is_numeric(id));
            valid.then(|| id.to_owned())
        })
        .collect()
}

fn is_identifier(text: &str) -> bool {
    !text.is_empty()
        && text
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || byte == b'-')
}

fn is_digits(text: &str) -> bool {
    !text.is_empty() && text.bytes().all(|byte| byte.is_ascii_digit())
}

fn is_numeric(text: &str) -> bool {
    is_digits(text) && (text == "0" || !text.starts_with('0'))
}

/// `SemVer` 2.0 precedence.
fn compare(left: &Semver, right: &Semver) -> Ordering {
    compare_core(&left.core, &right.core).then_with(|| {
        match (left.pre.is_empty(), right.pre.is_empty()) {
            (false, false) => compare_identifiers(&left.pre, &right.pre),
            (plain, other) => plain.cmp(&other),
        }
    })
}

fn compare_core(left: &[String; 3], right: &[String; 3]) -> Ordering {
    left.iter()
        .zip(right)
        .map(|(a, b)| compare_numeric(a, b))
        .find(|ordering| *ordering != Ordering::Equal)
        .unwrap_or(Ordering::Equal)
}

fn compare_numeric(left: &str, right: &str) -> Ordering {
    left.len().cmp(&right.len()).then_with(|| left.cmp(right))
}

fn compare_identifiers(left: &[String], right: &[String]) -> Ordering {
    left.iter()
        .zip(right)
        .map(|(a, b)| compare_identifier(a, b))
        .find(|ordering| *ordering != Ordering::Equal)
        .unwrap_or_else(|| left.len().cmp(&right.len()))
}

fn compare_identifier(left: &str, right: &str) -> Ordering {
    match (is_digits(left), is_digits(right)) {
        (true, true) => compare_numeric(left, right),
        (true, false) => Ordering::Less,
        (false, true) => Ordering::Greater,
        (false, false) => left.cmp(right),
    }
}
