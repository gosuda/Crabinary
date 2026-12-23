//! The `budget-binds` edit and the two S10 measurement fixtures.

use std::path::Path;

use toml::{Table, Value};

use super::{read, write};
use crate::failure::Failure;

const S10: &str = "crates/gate/measurements/s10.toml";
const HOST: &str = "depot-ubuntu-24.04";

/// Writes the fixture of one S10 state before the copy is committed.
pub(in crate::fault) fn fixture(copy: &Path, state: &str) -> Result<(), Failure> {
    let text = read(copy, S10)?;
    let fixed = match state {
        "s10-before" => without(&text, "clean_check"),
        _ => with_clean_check(&text)?,
    };
    write(copy, S10, fixed.as_bytes()).map(drop)
}

fn without(text: &str, section: &str) -> String {
    let header = format!("[{section}]");
    let mut skipping = false;
    text.split_inclusive('\n')
        .filter(|line| {
            if line.starts_with('[') {
                skipping = line.trim_end() == header;
            }
            !skipping
        })
        .collect()
}

fn with_clean_check(text: &str) -> Result<String, Failure> {
    let table = parse(S10, text)?;
    if table.contains_key("clean_check") {
        return Ok(text.to_string());
    }
    let entry = table
        .get("rebaseline")
        .and_then(Value::as_table)
        .ok_or_else(|| Failure::tool(format!("{S10}: no `rebaseline` entry")))?;
    let mut fixed = format!("{text}\n[clean_check]\n");
    for key in [
        "median_s",
        "budget_s",
        "host_class",
        "measured_revision",
        "measured_at",
    ] {
        let value = entry
            .get(key)
            .and_then(literal)
            .ok_or_else(|| Failure::tool(format!("{S10}: `rebaseline` has no `{key}`")))?;
        fixed.extend([key, " = ", &value, "\n"]);
    }
    Ok(fixed)
}

fn literal(value: &Value) -> Option<String> {
    match value {
        Value::String(text) => Some(format!("\"{text}\"")),
        Value::Integer(number) => Some(number.to_string()),
        Value::Float(number) => Some(format!("{number:?}")),
        _ => None,
    }
}

/// Sets the budget entry that row `cost` uses to 1 s and returns its file.
pub(super) fn lower(copy: &Path, stage: u8, s10_state: Option<&str>) -> Result<String, Failure> {
    let (path, section) = match s10_state {
        Some("s10-before") => (S10.to_string(), "rebaseline"),
        Some(_) => (S10.to_string(), "clean_check"),
        None => applicable(copy, stage)?,
    };
    let text = read(copy, &path)?;
    let lowered = set_budget(&text, section)
        .ok_or_else(|| Failure::tool(format!("{path}: no budget in `{section}`")))?;
    write(copy, &path, lowered.as_bytes())
}

fn applicable(copy: &Path, stage: u8) -> Result<(String, &'static str), Failure> {
    let own = format!("crates/gate/measurements/s{stage}.toml");
    if copy.join(&own).exists() && has_rebaseline(&parse(&own, &read(copy, &own)?)?) {
        return Ok((own, "rebaseline"));
    }
    let previous = stage.saturating_sub(1);
    let path = format!("crates/gate/measurements/s{previous}.toml");
    Ok((path, "clean_check"))
}

fn has_rebaseline(table: &Table) -> bool {
    table
        .get("rebaseline")
        .and_then(|entry| entry.get("host_class"))
        .and_then(Value::as_str)
        == Some(HOST)
}

fn parse(path: &str, text: &str) -> Result<Table, Failure> {
    text.parse()
        .map_err(|error| Failure::tool(format!("{path}: {error}")))
}

fn set_budget(text: &str, section: &str) -> Option<String> {
    let header = format!("[{section}]");
    let mut inside = false;
    let mut found = false;
    let lines = text
        .split_inclusive('\n')
        .map(|line| {
            if line.starts_with('[') {
                inside = line.trim_end() == header;
            }
            let budget = inside && line.starts_with("budget_s ");
            found |= budget;
            if budget { "budget_s = 1\n" } else { line }
        })
        .collect();
    found.then_some(lines)
}
