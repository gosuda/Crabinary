//! `gate scan manifests`: the member, dependency, name, licence, source and workflow rules.

mod edges;
mod licences;
mod members;
mod names;
mod sources;
#[cfg(test)]
mod sources_tests;
mod tables;
#[cfg(test)]
mod tests;
mod tree;
mod versions;
mod workflow;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use crate::failure::{self, Failure};
use crate::scan_floor::lex;
use tree::Tree;

/// One violated rule.
#[derive(Debug)]
pub(crate) struct Finding {
    path: PathBuf,
    line: u32,
    rule: &'static str,
    detail: String,
}

impl Finding {
    fn new(path: &Path, line: u32, rule: &'static str, detail: impl Into<String>) -> Finding {
        Finding {
            path: path.to_path_buf(),
            line,
            rule,
            detail: detail.into(),
        }
    }

    fn render(&self) -> String {
        format!(
            "{}:{}: {}: {}",
            self.path.display(),
            self.line,
            self.rule,
            self.detail
        )
    }
}

/// Runs the scan over the optional root directory, else the working directory.
pub(crate) fn command(args: &[String]) -> Result<(), Failure> {
    let root = match args {
        [] => Path::new("."),
        [root] => Path::new(root),
        _ => return Err(Failure::tool("usage: gate scan manifests [<root>]")),
    };
    let report = scan(root)?;
    println!("manifests: read {} files", report.read);
    if report.findings.is_empty() {
        return Ok(());
    }
    for finding in &report.findings {
        println!("{}", finding.render());
    }
    Err(Failure::finding(format!(
        "{} manifest findings",
        report.findings.len()
    )))
}

struct Report {
    findings: Vec<Finding>,
    read: usize,
}

fn scan(root: &Path) -> Result<Report, Failure> {
    let tree = Tree::load(root)?;
    let mut findings = Vec::new();
    let allowed = licences::allow_list(&tree.constraints)?;
    let authorized = sources::authorized(&tree.constraints)?;
    edges::check(&tree, &tables::CRATES, &mut findings);
    members::check(&tree, &tables::CRATES, &mut findings)?;
    names::check_manifests(&tree, &mut findings);
    licences::check(&tree, &allowed, &mut findings)?;
    sources::check(&tree, &authorized, &mut findings)?;
    versions::check(&tree, &mut findings)?;
    let mut compiler_namers = BTreeSet::new();
    let read = check_files(&tree, &mut findings, &mut compiler_namers)?;
    names::check_compiler_count(&tree, &compiler_namers, &mut findings);
    Ok(Report { findings, read })
}

fn check_files(
    tree: &Tree,
    findings: &mut Vec<Finding>,
    namers: &mut BTreeSet<String>,
) -> Result<usize, Failure> {
    let mut read = 4 + tree.members.len() + tree.vendored.len();
    for path in &tree.files {
        read += 1;
        check_file(tree, path, findings, namers)?;
    }
    Ok(read)
}

fn check_file(
    tree: &Tree,
    path: &Path,
    findings: &mut Vec<Finding>,
    namers: &mut BTreeSet<String>,
) -> Result<(), Failure> {
    let full = tree.root.join(path);
    let bytes = failure::read(&full)?;
    if path.extension().is_some_and(|extension| extension == "rs") {
        return check_rust(tree, path, &bytes, findings, namers);
    }
    names::check_text(path, &bytes, findings);
    if path.starts_with(".github") {
        workflow::check(path, &bytes, findings);
    }
    Ok(())
}

fn check_rust(
    tree: &Tree,
    path: &Path,
    bytes: &[u8],
    findings: &mut Vec<Finding>,
    namers: &mut BTreeSet<String>,
) -> Result<(), Failure> {
    let full = tree.root.join(path);
    let source = std::str::from_utf8(bytes).map_err(|error| Failure::at(&full, error))?;
    let tokens = lex::lex(source)
        .map_err(|error| Failure::at(&full, format!("line {}: unterminated token", error.line)))?;
    names::record_compiler_member(tree, path, &lex::literal(&tokens), namers);
    names::check_rust(path, &lex::literal(&tokens), findings);
    if let Some(member) = tree.crate_root_of(path) {
        edges::check_pub_use(path, &lex::stripped(&tokens), member, findings);
    }
    Ok(())
}
