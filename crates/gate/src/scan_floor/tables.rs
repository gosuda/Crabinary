//! Markdown tables and bullet text of the normative documents.

use std::path::Path;

use super::source;
use crate::failure::Failure;

/// One table with the heading that precedes it.
pub(super) struct Table {
    pub(super) heading: String,
    /// Text of the lines between the heading and the table.
    pub(super) intro: String,
    pub(super) header: Vec<String>,
    /// Line number and cells of each row.
    pub(super) rows: Vec<(u32, Vec<String>)>,
}

impl Table {
    /// Index of the column with this header, ignoring case.
    pub(super) fn column(&self, name: &str) -> Option<usize> {
        self.header
            .iter()
            .position(|h| h.eq_ignore_ascii_case(name))
    }
}

pub(super) struct Document {
    pub(super) text: String,
    pub(super) tables: Vec<Table>,
}

impl Document {
    /// One line per table with its row count.
    pub(super) fn counts(&self, path: &str) -> Vec<String> {
        let line = |t: &Table| format!("{path} table \"{}\": {} rows", t.heading, t.rows.len());
        self.tables.iter().map(line).collect()
    }
}

pub(super) fn read(root: &Path, path: &str) -> Result<Document, Failure> {
    let text = source::text(root, path)?;
    let tables = parse(&text);
    Ok(Document { text, tables })
}

fn parse(text: &str) -> Vec<Table> {
    let mut tables: Vec<Table> = Vec::new();
    let mut heading = String::new();
    let mut intro = String::new();
    let mut open = false;
    let lines: Vec<&str> = text.lines().collect();
    for (at, line) in lines.iter().enumerate() {
        let number = u32::try_from(at + 1).unwrap_or(u32::MAX);
        if !line.starts_with('|') {
            open = false;
            note(line, &mut heading, &mut intro);
        } else if open {
            push_row(&mut tables, number, line);
        } else if lines.get(at + 1).is_some_and(|next| separator(next)) {
            open = true;
            tables.push(Table {
                heading: heading.clone(),
                intro: intro.clone(),
                header: cells(line),
                rows: Vec::new(),
            });
        }
    }
    tables
}

fn note(line: &str, heading: &mut String, intro: &mut String) {
    if line.starts_with('#') {
        *heading = line.trim_start_matches('#').trim().to_string();
        intro.clear();
    } else {
        intro.push_str(line);
        intro.push('\n');
    }
}

fn push_row(tables: &mut [Table], number: u32, line: &str) {
    if separator(line) {
        return;
    }
    if let Some(table) = tables.last_mut() {
        table.rows.push((number, cells(line)));
    }
}

fn separator(line: &str) -> bool {
    line.starts_with('|')
        && line.contains('-')
        && line.chars().all(|c| matches!(c, '|' | '-' | ':' | ' '))
}

/// Trimmed cells of a row; `\|` is a literal bar.
fn cells(line: &str) -> Vec<String> {
    let body = line.trim().strip_prefix('|').unwrap_or(line);
    let body = body.strip_suffix('|').unwrap_or(body);
    let mut cells = vec![String::new()];
    let mut escaped = false;
    for c in body.chars() {
        if c == '|' && !escaped {
            cells.push(String::new());
        } else if let Some(cell) = cells.last_mut() {
            cell.push(c);
        }
        escaped = c == '\\' && !escaped;
    }
    cells
        .iter()
        .map(|cell| cell.trim().replace("\\|", "|"))
        .collect()
}
