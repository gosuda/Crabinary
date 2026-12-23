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
    core: [u64; 3],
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
    let text = text.split('+').next()?;
    let (core, pre) = text.split_once('-').unwrap_or((text, ""));
    let mut parts = core.split('.').map(|part| part.parse::<u64>().ok());
    let core = [parts.next()??, parts.next()??, parts.next()??];
    let pre = pre
        .split('.')
        .filter(|p| !p.is_empty())
        .map(str::to_string)
        .collect();
    parts.next().is_none().then_some(Semver { core, pre })
}

/// `SemVer` 2.0 precedence.
fn compare(left: &Semver, right: &Semver) -> Ordering {
    left.core
        .cmp(&right.core)
        .then_with(|| match (left.pre.is_empty(), right.pre.is_empty()) {
            (false, false) => identifiers(&left.pre, &right.pre),
            (plain, other) => plain.cmp(&other),
        })
}

fn identifiers(left: &[String], right: &[String]) -> Ordering {
    left.iter()
        .map(|id| key(id))
        .cmp(right.iter().map(|id| key(id)))
}

fn key(id: &str) -> (u8, u64, &str) {
    match id.parse::<u64>() {
        Ok(number) => (0, number, ""),
        Err(_) => (1, 0, id),
    }
}
