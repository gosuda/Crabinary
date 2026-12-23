//! Members, allowed edges, outside dependencies, the adapter and `pub use`.

use std::path::Path;

use super::Finding;
use super::tables::Row;
use super::tree::{Dependency, Member, Section, Tree};
use crate::scan_floor::lex::Token;

const ADAPTER: &str = "reference_1_100";
const LEAF: &str = "receipt";
const STANDARD: [&str; 5] = ["std", "core", "alloc", "proc_macro", "test"];

pub(super) fn check(tree: &Tree, rows: &[Row], findings: &mut Vec<Finding>) {
    let path = &tree.workspace.path;
    for pattern in &tree.patterns {
        let line = tree.workspace.line_of(pattern);
        let detail = format!("`{pattern}` is not a crate of the record");
        findings.push(Finding::new(path, line, "members", detail));
    }
    for member in &tree.members {
        check_member(member, rows, findings);
    }
}

fn check_member(member: &Member, rows: &[Row], findings: &mut Vec<Finding>) {
    let row = rows.iter().find(|row| row.name == member.name);
    let listed = member.dir == format!("crates/{}", member.name);
    let Some(row) = row.filter(|_| listed) else {
        let detail = format!(
            "`{}` at `{}` is not a crate of the record",
            member.name, member.dir
        );
        let line = member.manifest.line_of("name");
        findings.push(Finding::new(&member.manifest.path, line, "members", detail));
        return;
    };
    for dependency in &member.dependencies {
        if let Some((rule, detail)) = refusal(row, rows, dependency) {
            let line = member.manifest.line_of(&dependency.key);
            findings.push(Finding::new(&member.manifest.path, line, rule, detail));
        }
    }
}

/// The rule that forbids `dependency` for the crate of `row`, with its detail.
fn refusal(row: &Row, rows: &[Row], dependency: &Dependency) -> Option<(&'static str, String)> {
    let package = dependency.package.as_str();
    let name = row.name;
    if package == ADAPTER {
        let detail = format!("`{name}` depends on `{ADAPTER}`");
        return Some(("adapter dependency", detail));
    }
    if internal(rows, dependency) {
        let allowed = package == LEAF || row.crates.contains(&package);
        let detail = format!("edge from `{name}` to `{package}` is not in the table");
        return (!allowed).then_some(("allowed edges", detail));
    }
    let dev = dependency.section == Section::Dev && row.dev.contains(&package);
    let allowed = dev || row.outside.contains(&package);
    let detail = format!("`{name}` may not depend on `{package}`");
    (!allowed).then_some(("outside dependencies", detail))
}

/// A path dependency on the crate of that name.
fn internal(rows: &[Row], dependency: &Dependency) -> bool {
    let Some(path) = &dependency.path else {
        return false;
    };
    Path::new(path).ends_with(&dependency.package)
        && rows.iter().any(|row| row.name == dependency.package)
}

/// Fails on a `pub use` or `pub extern crate` of another crate at a crate root.
pub(super) fn check_pub_use(
    path: &Path,
    tokens: &[Token<'_>],
    member: &Member,
    findings: &mut Vec<Finding>,
) {
    let mut depth = 0_u32;
    for (index, token) in tokens.iter().enumerate() {
        if token.is("{") {
            depth += 1;
        } else if token.is("}") {
            depth = depth.saturating_sub(1);
        } else if depth == 0 && token.is("pub") {
            report_export(path, &tokens[index + 1..], member, findings);
        }
    }
}

fn report_export(path: &Path, after: &[Token<'_>], member: &Member, findings: &mut Vec<Finding>) {
    let names = match after {
        [first, rest @ ..] if first.is("use") => roots(rest),
        [first, second, name, ..] if first.is("extern") && second.is("crate") => vec![*name],
        _ => return,
    };
    for name in names {
        if foreign(member, name.text) {
            let detail = format!("`pub use` exports from `{}`", name.text);
            findings.push(Finding::new(path, name.line, "pub use", detail));
        }
    }
}

/// The first segment of each path that a use tree starts with. A leading `::`
/// stands for itself.
fn roots<'a>(tree: &[Token<'a>]) -> Vec<Token<'a>> {
    let mut roots = Vec::new();
    let mut depth = 0_u32;
    let mut start = true;
    for token in tree.iter().take_while(|token| !token.is(";")) {
        if start && !token.is("{") {
            roots.push(*token);
        }
        if token.is("{") {
            depth += 1;
        } else if token.is("}") {
            depth = depth.saturating_sub(1);
        }
        start = (start && token.is("{")) || (depth == 1 && token.is(","));
    }
    roots
}

fn foreign(member: &Member, root: &str) -> bool {
    let named = |dependency: &Dependency| dependency.key.replace('-', "_") == root;
    root == ":" || STANDARD.contains(&root) || member.dependencies.iter().any(named)
}
