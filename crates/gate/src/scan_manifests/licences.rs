//! The licence allow-list of `CONSTRAINTS.md` over the vendored manifests.

use std::path::PathBuf;

use toml::Value;

use super::Finding;
use super::tree::Tree;
use crate::failure::Failure;

const RULE: &str = "licences";

/// The backticked ids of the first sentence of the row `Licences`.
pub(super) fn allow_list(constraints: &(PathBuf, String)) -> Result<Vec<String>, Failure> {
    let (path, text) = constraints;
    let cell = text.lines().find_map(|line| {
        let (first, rest) = line.strip_prefix('|')?.split_once('|')?;
        (first.trim() == "Licences").then(|| rest.split('|').next().unwrap_or_default())
    });
    let sentence = cell.and_then(|cell| cell.split(". ").next());
    let ids: Vec<String> = sentence
        .into_iter()
        .flat_map(|sentence| sentence.split('`').skip(1).step_by(2))
        .map(str::to_owned)
        .collect();
    if ids.is_empty() {
        return Err(Failure::tool(format!(
            "{}: table of rules: row `Licences` is missing or malformed",
            path.display()
        )));
    }
    Ok(ids)
}

pub(super) fn check(
    tree: &Tree,
    allowed: &[String],
    findings: &mut Vec<Finding>,
) -> Result<(), Failure> {
    for path in &tree.vendored {
        let manifest = tree.manifest(path)?;
        if manifest.table.get("package").is_none() {
            continue;
        }
        let licence = manifest.package("license").and_then(Value::as_str);
        if !licence.is_some_and(|expression| permitted(expression, allowed)) {
            let detail = licence.map_or_else(
                || "no `license` key".to_owned(),
                |expression| format!("`{expression}` is not in the allow-list"),
            );
            let line = manifest.line_of("license");
            findings.push(Finding::new(path, line, RULE, detail));
        }
    }
    Ok(())
}

/// Whether one alternative of each `OR` and every part of each `AND` of a
/// well-formed SPDX expression is allowed. `/` reads as `OR`.
pub(super) fn permitted(expression: &str, allowed: &[String]) -> bool {
    let spaced = expression
        .replace('/', " OR ")
        .replace('(', " ( ")
        .replace(')', " ) ");
    let tokens: Vec<&str> = spaced.split_whitespace().collect();
    let mut parser = Parser {
        tokens: &tokens,
        allowed,
    };
    parser.any() == Some(true) && parser.tokens.is_empty()
}

struct Parser<'a> {
    tokens: &'a [&'a str],
    allowed: &'a [String],
}

impl<'a> Parser<'a> {
    fn take(&mut self) -> Option<&'a str> {
        let (first, rest) = self.tokens.split_first()?;
        self.tokens = rest;
        Some(first)
    }

    fn eat(&mut self, word: &str) -> bool {
        let found = self.tokens.first() == Some(&word);
        if found {
            self.take();
        }
        found
    }

    fn any(&mut self) -> Option<bool> {
        let mut value = self.all()?;
        while self.eat("OR") {
            value |= self.all()?;
        }
        Some(value)
    }

    fn all(&mut self) -> Option<bool> {
        let mut value = self.term()?;
        while self.eat("AND") {
            value &= self.term()?;
        }
        Some(value)
    }

    fn term(&mut self) -> Option<bool> {
        let first = self.take()?;
        if first == "(" {
            let value = self.any()?;
            return self.eat(")").then_some(value);
        }
        if matches!(first, ")" | "AND" | "OR" | "WITH") {
            return None;
        }
        let id = if self.eat("WITH") {
            format!("{first} WITH {}", self.take()?)
        } else {
            first.to_owned()
        };
        Some(self.allowed.contains(&id))
    }
}
