//! Paths into a private module of another workspace crate.

use std::collections::{BTreeMap, BTreeSet};

use super::Finding;
use super::lex::{Kind, Token};
use super::source::{File, groups};

/// Module path (crate name first) to its visibility.
type Modules = BTreeMap<Vec<String>, bool>;

pub(super) fn check(files: &[File<'_>], findings: &mut Vec<Finding>) {
    let mut modules = Modules::new();
    for file in files {
        declarations(file, &mut modules);
    }
    let crates: BTreeSet<String> = modules.keys().map(|path| path[0].clone()).collect();
    for file in files {
        references(file, &crates, &modules, findings);
    }
}

/// Crate name and module path of a source below `src/`.
fn module_of(path: &str) -> Option<Vec<String>> {
    let (name, rest) = path.strip_prefix("crates/")?.split_once("/src/")?;
    let stem = rest.strip_suffix(".rs")?;
    let below = stem
        .split('/')
        .filter(|part| !matches!(*part, "lib" | "main" | "mod"));
    Some(
        std::iter::once(name)
            .chain(below)
            .map(str::to_string)
            .collect(),
    )
}

fn declarations(file: &File<'_>, modules: &mut Modules) {
    let Some(parent) = module_of(file.path) else {
        return;
    };
    let code = &file.code;
    for at in 0..code.len().saturating_sub(1) {
        if file.in_stringify(at) || !code[at].is("mod") || code[at + 1].kind != Kind::Ident {
            continue;
        }
        let mut path = parent.clone();
        path.push(code[at + 1].text.to_string());
        let public = at > 0 && code[at - 1].is("pub");
        modules.insert(path, public);
    }
}

fn references(
    file: &File<'_>,
    crates: &BTreeSet<String>,
    modules: &Modules,
    findings: &mut Vec<Finding>,
) {
    let own = module_of(file.path).map(|path| path[0].clone());
    let code = &file.code;
    let Ok(close) = groups(code) else {
        return;
    };
    let walk = Walk {
        code,
        close: &close,
        modules,
    };
    for (at, token) in code.iter().enumerate() {
        if !foreign_root(file, crates, own.as_deref(), at) {
            continue;
        }
        let mut private = Vec::new();
        walk.path(at + 1, &[token.text.to_string()], &mut private);
        for (line, module) in private {
            let message = format!("path into the private module {module}");
            findings.push(Finding::new("private-path", file.path, line, message));
        }
    }
}

fn foreign_root(file: &File<'_>, crates: &BTreeSet<String>, own: Option<&str>, at: usize) -> bool {
    let code = &file.code;
    let name = code[at].text;
    let foreign = crates.contains(name) && own != Some(name);
    let inside = at >= 2 && code[at - 1].is(":") && code[at - 2].is(":");
    !file.in_stringify(at) && foreign && !inside
}

struct Walk<'a> {
    code: &'a [Token<'a>],
    close: &'a [usize],
    modules: &'a Modules,
}

impl Walk<'_> {
    /// Follows the `::segment` or `::{..}` that starts at `at`.
    fn path(&self, at: usize, parent: &[String], private: &mut Vec<(u32, String)>) {
        if !self.separator(at) {
            return;
        }
        match self.code.get(at + 2) {
            Some(token) if token.is("{") => self.group(at + 2, parent, private),
            Some(_) => self.segment(at + 2, parent, private),
            None => {}
        }
    }

    fn separator(&self, at: usize) -> bool {
        self.code.get(at).is_some_and(|t| t.is(":"))
            && self.code.get(at + 1).is_some_and(|t| t.is(":"))
    }

    fn segment(&self, at: usize, parent: &[String], private: &mut Vec<(u32, String)>) {
        let token = &self.code[at];
        let mut path = parent.to_vec();
        path.push(token.text.to_string());
        match self.modules.get(&path) {
            Some(true) => self.path(at + 1, &path, private),
            Some(false) if self.separator(at + 1) => private.push((token.line, path.join("::"))),
            _ => {}
        }
    }

    /// Each item of a use group starts a path below `parent`.
    fn group(&self, open: usize, parent: &[String], private: &mut Vec<(u32, String)>) {
        let end = self.close[open];
        let mut at = open + 1;
        let mut first = true;
        while at < end {
            first.then(|| self.segment(at, parent, private));
            first = self.code[at].is(",");
            at = self.close[at] + 1;
        }
    }
}
