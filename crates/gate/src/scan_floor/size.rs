//! Module, proof and state machine limits.

use std::collections::BTreeSet;
use std::path::Path;

use super::Finding;
use super::source::{self, File, Inputs};
use super::tables::{Document, Table};
use crate::failure::Failure;

const MODULE_LINES: usize = 400;
const PROOF_LINES: usize = 40;
/// States, transitions and variables.
const MACHINE: [(&str, usize); 3] = [("states", 7), ("transitions", 12), ("variables", 4)];

pub(super) fn module(file: &File<'_>, findings: &mut Vec<Finding>) {
    let lines = file.text.lines().count();
    if lines > MODULE_LINES {
        let message = format!("module has {lines} lines, the limit is {MODULE_LINES}");
        findings.push(Finding::new("module-size", file.path, 1, message));
    }
}

/// The proof row binds from stage S1.
pub(super) fn proofs(
    root: &Path,
    inputs: &Inputs,
    findings: &mut Vec<Finding>,
) -> Result<(), Failure> {
    for path in &inputs.models {
        let text = source::text(root, path)?;
        if inputs.stage >= 1 {
            proof_file(path, &text, findings);
        }
    }
    Ok(())
}

fn proof_file(path: &str, text: &str, findings: &mut Vec<Finding>) {
    let mut start = None;
    let mut end = None;
    for (at, line) in text.lines().chain(["===="]).enumerate() {
        let word = line.split_whitespace().next().unwrap_or_default();
        let boundary = matches!(word, "THEOREM" | "LEMMA") || word.starts_with("====");
        if boundary {
            report_proof(path, start, end, findings);
            start = (!word.starts_with('=')).then_some(at);
            end = None;
        }
        if line.split_whitespace().any(|w| w == "QED") {
            end = Some(at);
        }
    }
}

fn report_proof(path: &str, start: Option<usize>, end: Option<usize>, findings: &mut Vec<Finding>) {
    let (Some(start), Some(end)) = (start, end) else {
        return;
    };
    let lines = end + 1 - start;
    if lines > PROOF_LINES {
        let line = u32::try_from(start + 1).unwrap_or(u32::MAX);
        let message = format!("proof has {lines} lines, the limit is {PROOF_LINES}");
        findings.push(Finding::new("proof-size", path, line, message));
    }
}

/// Counts each machine of the machine table against its tables and bullet.
pub(super) fn machines(spec: &Document, findings: &mut Vec<Finding>) -> Result<String, Failure> {
    let listed = spec
        .tables
        .iter()
        .filter(|t| t.column("machine") == Some(0) && t.column("states").is_some());
    let mut count = 0;
    for table in listed {
        for entry in &table.rows {
            machine(spec, table, entry, findings)?;
            count += 1;
        }
    }
    Ok(format!("SPEC.md machines: {count}"))
}

fn machine(
    spec: &Document,
    table: &Table,
    (line, row): &(u32, Vec<String>),
    findings: &mut Vec<Finding>,
) -> Result<(), Failure> {
    let name = row.first().map_or("", String::as_str);
    let counted = count(spec, name);
    for ((label, limit), found) in MACHINE.into_iter().zip(counted) {
        let declared = table
            .column(label)
            .and_then(|at| row.get(at))
            .and_then(|cell| cell.parse::<usize>().ok())
            .ok_or_else(|| Failure::tool(format!("SPEC.md:{}: no {label} count", *line)))?;
        if declared != found {
            let message = format!("{name}: {label} declared {declared}, counted {found}");
            findings.push(Finding::new("machine-size", "SPEC.md", *line, message));
        }
        if declared.max(found) > limit {
            let message = format!("{name}: more than {limit} {label}");
            findings.push(Finding::new("machine-size", "SPEC.md", *line, message));
        }
    }
    Ok(())
}

/// Named states, transition rows and named variables of one machine.
fn count(spec: &Document, name: &str) -> [usize; 3] {
    let mut states = BTreeSet::new();
    let mut transitions = 0;
    let tables = spec
        .tables
        .iter()
        .filter(|t| t.header.first().is_some_and(|h| h == name) && t.column("from") == Some(1));
    for table in tables {
        transitions += table.rows.len();
        for (_, row) in &table.rows {
            row.iter()
                .skip(1)
                .take(2)
                .for_each(|cell| states.extend(state_names(cell)));
        }
    }
    [states.len(), transitions, variables(&spec.text, name)]
}

fn state_names(cell: &str) -> impl Iterator<Item = String> {
    without_parentheses(cell)
        .split(|c: char| !c.is_ascii_alphanumeric())
        .filter(|w| w.starts_with(|c: char| c.is_ascii_uppercase()))
        .filter(|w| w.chars().all(|c| c.is_ascii_alphabetic()))
        .map(str::to_string)
        .collect::<Vec<_>>()
        .into_iter()
}

fn without_parentheses(text: &str) -> String {
    let mut depth = 0u32;
    let mut kept = String::new();
    for c in text.chars() {
        match c {
            '(' => depth += 1,
            ')' => depth = depth.saturating_sub(1),
            _ if depth == 0 => kept.push(c),
            _ => {}
        }
    }
    kept
}

/// Names after `V: ` in the `## Machines` bullet of this machine.
fn variables(text: &str, name: &str) -> usize {
    let section = text
        .split_once("## Machines")
        .map_or("", |(_, rest)| rest.split("\n## ").next().unwrap_or(rest));
    let bullet = section.lines().find(|line| {
        line.strip_prefix("- ")
            .is_some_and(|rest| rest.split(['(', '.']).next() == Some(name))
    });
    let Some(bullet) = bullet.map(without_parentheses) else {
        return 0;
    };
    let Some((_, list)) = bullet.split_once("V: ") else {
        return 0;
    };
    let list = list.split(". ").next().unwrap_or(list);
    list.trim_end_matches('.')
        .split(',')
        .filter(|v| !v.trim().is_empty())
        .count()
}
