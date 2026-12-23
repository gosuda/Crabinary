//! The Exceptions table and the `unsafe` and `#[ignore]` uses that need a row.

use std::path::Path;

use super::Finding;
use super::expiry;
use super::lex::Token;
use super::source::{File, Inputs, groups};
use super::tables::{Document, Table};
use crate::failure::Failure;

const UNSAFE_RULE: &str = "Unsafe code";
const TEST_RULE: &str = "Tests";
const COLUMNS: [&str; 5] = ["Rule", "Path", "Owner", "Reason", "Expiry"];

/// Paths with a valid, unexpired row.
#[derive(Default)]
pub(super) struct Listed {
    unsafe_paths: Vec<String>,
    ignore_paths: Vec<String>,
}

impl Listed {
    pub(super) fn allows_unsafe(&self, path: &str) -> bool {
        self.unsafe_paths.iter().any(|p| p == path)
    }
}

pub(super) fn check(
    root: &Path,
    inputs: &Inputs,
    constraints: &Document,
    findings: &mut Vec<Finding>,
) -> Result<Listed, Failure> {
    malformed(constraints, findings);
    let table = constraints
        .tables
        .iter()
        .find(|t| t.heading == "Exceptions")
        .ok_or_else(|| Failure::tool("CONSTRAINTS.md: no Exceptions table"))?;
    let columns = columns(table)?;
    let mut listed = Listed::default();
    for (line, row) in &table.rows {
        let problem = match cells(row, &columns) {
            Some(cells) => judge(root, inputs.stage, constraints, &cells, &mut listed)?,
            None => Some("row does not parse".to_string()),
        };
        if let Some(problem) = problem {
            findings.push(Finding::new("exceptions", "CONSTRAINTS.md", *line, problem));
        }
    }
    Ok(listed)
}

/// The problem of a row; a sound row is listed.
fn judge(
    root: &Path,
    stage: u32,
    constraints: &Document,
    cells: &[String; 5],
    listed: &mut Listed,
) -> Result<Option<String>, Failure> {
    let problem = row_problem(root, stage, constraints, cells)?;
    if problem.is_none() {
        accept(listed, cells);
    }
    Ok(problem)
}

fn malformed(constraints: &Document, findings: &mut Vec<Finding>) {
    for table in &constraints.tables {
        let width = table.header.len();
        for (line, _) in table.rows.iter().filter(|(_, row)| row.len() != width) {
            let message = format!("table \"{}\": row does not parse", table.heading);
            findings.push(Finding::new("exceptions", "CONSTRAINTS.md", *line, message));
        }
    }
}

fn columns(table: &Table) -> Result<[usize; 5], Failure> {
    let mut at = [0; 5];
    for (slot, name) in at.iter_mut().zip(COLUMNS) {
        *slot = table.column(name).ok_or_else(|| {
            Failure::tool(format!("CONSTRAINTS.md: Exceptions table lacks {name}"))
        })?;
    }
    Ok(at)
}

/// The five cells of a row, without backticks and bracket tags.
fn cells(row: &[String], columns: &[usize; 5]) -> Option<[String; 5]> {
    let cell = |at: usize| row.get(columns[at]).map(|text| plain(text));
    (row.len() == 5)
        .then(|| Some([cell(0)?, cell(1)?, cell(2)?, cell(3)?, cell(4)?]))
        .flatten()
}

fn plain(cell: &str) -> String {
    let text = cell.trim();
    let tagged = text.ends_with(']');
    let text = match text.rfind('[') {
        Some(at) if tagged => &text[..at],
        _ => text,
    };
    text.trim().trim_matches('`').to_string()
}

fn row_problem(
    root: &Path,
    stage: u32,
    constraints: &Document,
    cells: &[String; 5],
) -> Result<Option<String>, Failure> {
    if let Some(at) = cells.iter().position(String::is_empty) {
        return Ok(Some(format!("blank {}", COLUMNS[at])));
    }
    let [rule, path, _, _, expires] = cells;
    if let Some(problem) = rule_problem(constraints, rule) {
        return Ok(Some(problem));
    }
    if !root.join(path).exists() {
        return Ok(Some(format!("path {path} does not exist")));
    }
    Ok(match expiry::passed(root, stage, path, expires)? {
        None => Some(format!("expiry \"{expires}\" has no allowed form")),
        Some(true) => Some(format!("expiry \"{expires}\" has passed")),
        Some(false) => None,
    })
}

/// A row must name one rule row, and that row must permit exceptions.
fn rule_problem(constraints: &Document, rule: &str) -> Option<String> {
    let mut named = constraints
        .tables
        .iter()
        .filter(|t| t.heading != "Exceptions")
        .flat_map(|t| t.rows.iter().map(move |(_, row)| (t, row)))
        .filter(|(_, row)| row.first().is_some_and(|cell| plain(cell) == rule));
    let Some((table, row)) = named.next() else {
        return Some(format!("\"{rule}\" names no rule row"));
    };
    let barred = table.intro.contains("permits an exception")
        || row
            .iter()
            .any(|c| c.to_lowercase().contains("no exception"));
    barred.then(|| format!("rule \"{rule}\" is marked \"no exception\""))
}

fn accept(listed: &mut Listed, cells: &[String; 5]) {
    let [rule, path, ..] = cells;
    match rule.as_str() {
        UNSAFE_RULE => listed.unsafe_paths.push(path.clone()),
        TEST_RULE => listed.ignore_paths.push(path.clone()),
        _ => {}
    }
}

/// Each `unsafe` use and `#[ignore]` outside a listed path.
pub(super) fn usage(file: &File<'_>, listed: &Listed, findings: &mut Vec<Finding>) {
    if !listed.allows_unsafe(file.path) {
        for token in file.code.iter().filter(|t| t.is("unsafe")) {
            let message = "unsafe without an unexpired Exceptions row";
            findings.push(Finding::new("unsafe", file.path, token.line, message));
        }
    }
    if listed.ignore_paths.iter().any(|p| p == file.path) {
        return;
    }
    for line in ignored(&file.code) {
        let message = "#[ignore] without an unexpired Exceptions row";
        findings.push(Finding::new("ignore", file.path, line, message));
    }
}

/// Lines of the attributes that ignore a test.
fn ignored(code: &[Token<'_>]) -> Vec<u32> {
    let Ok(close) = groups(code) else {
        return Vec::new();
    };
    let ignores = |at: &usize| {
        if !code[*at].is("#") || !code.get(at + 1).is_some_and(|t| t.is("[")) {
            return false;
        }
        let body = &code[at + 2..close[at + 1]];
        let head = body.first().map_or("", |t| t.text);
        head == "ignore" || (head == "cfg_attr" && body.iter().any(|t| t.is("ignore")))
    };
    (0..code.len())
        .filter(ignores)
        .map(|at| code[at].line)
        .collect()
}
