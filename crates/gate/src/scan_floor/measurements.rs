//! The `clean_check` and `rebaseline` entries of the measurement records (D55).

use std::path::Path;

use toml::{Table, Value};

use super::source::{self, Inputs};
use super::{Finding, expiry, git};
use crate::failure::Failure;

const DIRECTORY: &str = "crates/gate/measurements";
const ENTRIES: [(&str, &[&str]); 2] = [
    (
        "clean_check",
        &["median_s", "budget_s", "host_class", "measured_revision"],
    ),
    (
        "rebaseline",
        &[
            "median_s",
            "budget_s",
            "host_class",
            "measured_revision",
            "owner_yes_date",
        ],
    ),
];

pub(super) fn check(
    root: &Path,
    inputs: &Inputs,
    findings: &mut Vec<Finding>,
) -> Result<(), Failure> {
    for path in inputs.measurements.iter().filter(|p| is_toml(p)) {
        let table = parse(path, &source::text(root, path)?)?;
        entries(path, &table, findings);
    }
    let listed = git::run(
        root,
        &["ls-tree", "-r", "--name-only", git::BASE, "--", DIRECTORY],
    )?;
    for path in listed.lines().filter(|p| is_toml(p)) {
        removed(root, path, findings)?;
    }
    Ok(())
}

fn is_toml(path: &str) -> bool {
    Path::new(path).extension().is_some_and(|e| e == "toml")
}

fn parse(path: &str, text: &str) -> Result<Table, Failure> {
    toml::from_str(text).map_err(|error| Failure::tool(format!("{path}: {error}")))
}

fn entries(path: &str, table: &Table, findings: &mut Vec<Finding>) {
    for (name, required) in ENTRIES {
        let Some(value) = table.get(name) else {
            continue;
        };
        for missing in problems(value, required) {
            let message = format!("{name} lacks a valid {missing}");
            findings.push(Finding::new("measurements", path, 1, message));
        }
    }
}

fn problems<'a>(value: &Value, required: &[&'a str]) -> Vec<&'a str> {
    let Value::Table(entry) = value else {
        return vec!["table"];
    };
    let mut missing: Vec<&str> = required
        .iter()
        .copied()
        .filter(|key| !present(entry, key))
        .collect();
    if !entry
        .get("measured_at")
        .and_then(Value::as_str)
        .is_some_and(timestamp)
    {
        missing.push("measured_at");
    }
    missing
}

fn present(entry: &Table, key: &str) -> bool {
    let value = entry.get(key);
    match key {
        "median_s" | "budget_s" => {
            matches!(value, Some(Value::Float(_) | Value::Integer(_)))
        }
        "owner_yes_date" => value
            .and_then(Value::as_str)
            .and_then(expiry::date)
            .is_some(),
        _ => value.and_then(Value::as_str).is_some_and(|s| !s.is_empty()),
    }
}

/// `YYYY-MM-DDTHH:MM:SSZ` with a real date and time.
fn timestamp(text: &str) -> bool {
    let Some((day, time)) = text.strip_suffix('Z').and_then(|t| t.split_once('T')) else {
        return false;
    };
    let parts: Vec<&str> = time.split(':').collect();
    let limits = [23u32, 59, 60];
    let clock = parts.len() == 3
        && parts
            .iter()
            .zip(limits)
            .all(|(part, limit)| part.len() == 2 && part.parse::<u32>().is_ok_and(|n| n <= limit));
    clock && expiry::date(day).is_some()
}

/// An entry of the base copy must stay.
fn removed(root: &Path, path: &str, findings: &mut Vec<Finding>) -> Result<(), Failure> {
    let Some(base) = git::show(root, path)? else {
        return Ok(());
    };
    let base = parse(path, &base)?;
    let now = if root.join(path).exists() {
        parse(path, &source::text(root, path)?)?
    } else {
        Table::new()
    };
    for (name, _) in ENTRIES {
        if base.contains_key(name) && !now.contains_key(name) {
            let message = format!("the {name} entry was removed");
            findings.push(Finding::new("measurements", path, 1, message));
        }
    }
    Ok(())
}
