//! The JSON report of `sloplint` (D52).

use std::path::Path;

use serde::Deserialize;

use super::Finding;
use crate::failure::{Failure, read};

#[derive(Deserialize)]
struct Document {
    findings: Vec<Entry>,
    summary: Summary,
}

#[derive(Deserialize)]
struct Entry {
    rule: String,
    path: String,
    line: u32,
    message: String,
}

#[derive(Deserialize)]
struct Summary {
    skipped: u64,
}

pub(super) fn check(report: &Path, findings: &mut Vec<Finding>) -> Result<(), Failure> {
    let bytes = read(report)?;
    let document: Document = sonic_rs::from_slice(&bytes).map_err(|e| Failure::at(report, e))?;
    let outside = document.findings.iter().filter(|entry| {
        !entry
            .path
            .trim_start_matches("./")
            .starts_with("crates/gate/corpus/")
    });
    for entry in outside {
        let message = format!("{}: {}", entry.rule, entry.message);
        findings.push(Finding::new("sloplint", &entry.path, entry.line, message));
    }
    if document.summary.skipped > 0 {
        let message = format!("sloplint skipped {} files", document.summary.skipped);
        let path = report.to_string_lossy();
        findings.push(Finding::new("sloplint", &path, 0, message));
    }
    Ok(())
}
