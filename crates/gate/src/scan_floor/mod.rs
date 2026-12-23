//! `gate scan floor`: the static rules of the repository floor (plan S0 task 10).

mod comments;
mod complexity;
mod exceptions;
mod expiry;
mod git;
pub(crate) mod lex;
mod measurements;
mod names;
mod paths;
mod size;
mod sloplint;
mod source;
mod tables;
mod test_code;
#[cfg(test)]
mod tests;
mod versions;

use std::path::{Path, PathBuf};

use crate::failure::Failure;

const USAGE: &str = "usage: gate scan floor [--sloplint <report>] [<root>]";

/// One broken rule.
pub(crate) struct Finding {
    rule: &'static str,
    path: String,
    line: u32,
    message: String,
}

impl Finding {
    fn new(rule: &'static str, path: &str, line: u32, message: impl Into<String>) -> Finding {
        Finding {
            rule,
            path: path.to_string(),
            line,
            message: message.into(),
        }
    }

    fn render(&self) -> String {
        let Finding {
            rule,
            path,
            line,
            message,
        } = self;
        format!("{rule}: {path}:{line}: {message}")
    }
}

/// The findings and the row counts of one scan.
struct Report {
    findings: Vec<Finding>,
    notes: Vec<String>,
}

struct Options {
    root: PathBuf,
    sloplint: Option<PathBuf>,
}

/// Runs the scan; exit status 1 reports findings and 2 a tool error.
pub(crate) fn command(args: &[String]) -> Result<(), Failure> {
    let options = options(args)?;
    let mut report = scan(&options.root)?;
    if let Some(path) = options.sloplint.as_deref() {
        sloplint::check(path, &mut report.findings)?;
    }
    for line in &report.notes {
        println!("{line}");
    }
    for finding in &report.findings {
        println!("{}", finding.render());
    }
    match report.findings.len() {
        0 => Ok(()),
        count => Err(Failure::finding(format!("scan floor: {count} findings"))),
    }
}

fn options(args: &[String]) -> Result<Options, Failure> {
    let mut sloplint = None;
    let mut root = None;
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if arg == "--sloplint" {
            sloplint = Some(PathBuf::from(rest.next().ok_or_else(usage)?));
        } else if arg.starts_with('-') || root.replace(PathBuf::from(arg)).is_some() {
            return Err(usage());
        }
    }
    Ok(Options {
        root: root.unwrap_or_else(|| PathBuf::from(".")),
        sloplint,
    })
}

fn usage() -> Failure {
    Failure::tool(USAGE)
}

fn scan(root: &Path) -> Result<Report, Failure> {
    let inputs = source::Inputs::load(root)?;
    let files = source::parse(&inputs.sources)?;
    let constraints = tables::read(root, "CONSTRAINTS.md")?;
    let spec = tables::read(root, "SPEC.md")?;
    let mut findings = Vec::new();
    let listed = exceptions::check(root, &inputs, &constraints, &mut findings)?;
    let mut notes = constraints.counts("CONSTRAINTS.md");
    source_rules(&files, &listed, &mut findings)?;
    notes.push(document_rules(root, &inputs, &spec, &mut findings)?);
    notes.push(format!("scan floor: {} Rust files read", files.len()));
    Ok(Report { findings, notes })
}

fn document_rules(
    root: &Path,
    inputs: &source::Inputs,
    spec: &tables::Document,
    findings: &mut Vec<Finding>,
) -> Result<String, Failure> {
    size::proofs(root, inputs, findings)?;
    let note = size::machines(spec, findings)?;
    measurements::check(root, inputs, findings)?;
    versions::check(root, findings)?;
    Ok(note)
}

fn source_rules(
    files: &[source::File<'_>],
    listed: &exceptions::Listed,
    findings: &mut Vec<Finding>,
) -> Result<(), Failure> {
    for file in files {
        size::module(file, findings);
        exceptions::usage(file, listed, findings);
        names::check(file, listed, findings);
        comments::check(file, listed, findings);
        complexity::check(file, findings)?;
    }
    paths::check(files, findings);
    Ok(())
}
