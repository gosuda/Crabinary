//! Version raises of the copy, and the stage versions that D38 binds to sources.

use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

use toml::{Table, Value};

use super::{Changes, read, write};
use crate::failure::Failure;

const STAGE_VERSIONS: &str = "crates/gate/corpus/stage_versions.json";
/// The adapter sources that no `generate` binding covers.
const EXEMPT: [&str; 6] = [
    "project_b1.rs",
    "project_b2.rs",
    "project_b3.rs",
    "project_b4.rs",
    "expander.rs",
    "borrow_driver.rs",
];

/// Raises the crate and stage version of each owner whose sources changed.
pub(super) fn raise(copy: &Path, changes: &mut Changes) -> Result<(), Failure> {
    let owners = owners(&changes.paths);
    if owners.is_empty() || !copy.join(STAGE_VERSIONS).exists() {
        return Ok(());
    }
    let mut versions = versions(copy)?;
    let mut raised = false;
    for owner in owners {
        raised |= raise_owner(copy, &owner, &mut versions, changes)?;
    }
    if !raised {
        return Ok(());
    }
    let bytes = sonic_rs::to_string(&versions).map_err(|error| Failure::tool(error.to_string()))?;
    changes
        .paths
        .push(write(copy, STAGE_VERSIONS, bytes.as_bytes())?);
    changes.relock = true;
    Ok(())
}

fn versions(copy: &Path) -> Result<BTreeMap<String, String>, Failure> {
    let text = read(copy, STAGE_VERSIONS)?;
    sonic_rs::from_str(&text).map_err(|error| Failure::tool(format!("{STAGE_VERSIONS}: {error}")))
}

fn raise_owner(
    copy: &Path,
    owner: &str,
    versions: &mut BTreeMap<String, String>,
    changes: &mut Changes,
) -> Result<bool, Failure> {
    let Some(entry) = versions.get_mut(owner) else {
        return Ok(false);
    };
    let name = if owner == "execute" { "runner" } else { owner };
    *entry = bump(copy, name)?;
    changes.paths.push(format!("crates/{name}/Cargo.toml"));
    Ok(true)
}

fn owners(paths: &[String]) -> BTreeSet<String> {
    paths
        .iter()
        .filter_map(|path| path.strip_prefix("crates/")?.split_once("/src/"))
        .map(|(name, file)| owner(name, file))
        .collect()
}

fn owner(name: &str, file: &str) -> String {
    let lowered = name == "instance" || (name == "reference_1_100" && !EXEMPT.contains(&file));
    match name {
        _ if lowered => "generate".to_string(),
        "runner" => "execute".to_string(),
        _ => name.to_string(),
    }
}

/// Raises `[package].version` of one crate by one patch level and returns it.
pub(super) fn bump(copy: &Path, name: &str) -> Result<String, Failure> {
    let path = format!("crates/{name}/Cargo.toml");
    let text = read(copy, &path)?;
    let next = patch(&current(copy, &path, &text)?)
        .ok_or_else(|| Failure::tool(format!("{path}: version has no patch level")))?;
    let line = format!("version = \"{next}\"");
    let mut replaced = false;
    let lines: Vec<&str> = text
        .split('\n')
        .map(|old| {
            let found = !replaced && (old.starts_with("version ") || old.starts_with("version."));
            replaced |= found;
            if found { line.as_str() } else { old }
        })
        .collect();
    write(copy, &path, lines.join("\n").as_bytes())?;
    Ok(next)
}

fn current(copy: &Path, path: &str, text: &str) -> Result<String, Failure> {
    let manifest = parse(path, text)?;
    if let Some(own) = lookup(&manifest, &["package", "version"]).and_then(Value::as_str) {
        return Ok(own.to_string());
    }
    let workspace = parse("Cargo.toml", &read(copy, "Cargo.toml")?)?;
    lookup(&workspace, &["workspace", "package", "version"])
        .and_then(Value::as_str)
        .map(str::to_string)
        .ok_or_else(|| Failure::tool(format!("{path}: no version")))
}

fn parse(path: &str, text: &str) -> Result<Table, Failure> {
    text.parse()
        .map_err(|error| Failure::tool(format!("{path}: {error}")))
}

fn lookup<'a>(table: &'a Table, keys: &[&str]) -> Option<&'a Value> {
    let (first, rest) = keys.split_first()?;
    rest.iter()
        .try_fold(table.get(*first)?, |value, key| value.get(*key))
}

fn patch(version: &str) -> Option<String> {
    let (head, last) = version.rsplit_once('.')?;
    let next = last.parse::<u64>().ok()?.checked_add(1)?;
    Some(format!("{head}.{next}"))
}
