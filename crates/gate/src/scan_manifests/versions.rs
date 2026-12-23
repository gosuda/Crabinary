//! Stage versions of the stage and tool crates (D38).

use std::collections::BTreeMap;
use std::path::Path;

use toml::Value;

use super::Finding;
use super::tree::{Member, Tree};
use crate::failure::{self, Failure};

const RULE: &str = "stage versions";
const FILE: &str = "crates/gate/corpus/stage_versions.json";

/// Each owner with its crate.
const OWNERS: [(&str, &str); 11] = [
    ("syntax", "syntax"),
    ("resolve", "resolve"),
    ("typing", "typing"),
    ("body", "body"),
    ("instantiate", "instantiate"),
    ("generate", "generate"),
    ("assemble", "assemble"),
    ("execute", "runner"),
    ("format", "format"),
    ("lint", "lint"),
    ("doc", "doc"),
];

pub(super) fn check(tree: &Tree, findings: &mut Vec<Finding>) -> Result<(), Failure> {
    for member in &tree.members {
        let owns = OWNERS.iter().any(|(_, name)| *name == member.name);
        if owns && version(member).is_none() {
            let line = member.manifest.line_of("version");
            let detail = "`version` of `[package]` is not a literal string";
            findings.push(Finding::new(&member.manifest.path, line, RULE, detail));
        }
    }
    let path = tree.root.join(FILE);
    if !path.exists() {
        return Ok(());
    }
    let entries: BTreeMap<String, String> =
        sonic_rs::from_slice(&failure::read(&path)?).map_err(|error| Failure::at(&path, error))?;
    for (owner, recorded) in &entries {
        if member_of(tree, owner).and_then(version) != Some(recorded.as_str()) {
            let detail = format!("entry `{owner}` = `{recorded}` differs from its crate");
            findings.push(Finding::new(Path::new(FILE), 1, RULE, detail));
        }
    }
    Ok(())
}

fn member_of<'a>(tree: &'a Tree, owner: &str) -> Option<&'a Member> {
    let (_, name) = OWNERS.iter().find(|(known, _)| *known == owner)?;
    tree.members.iter().find(|member| member.name == *name)
}

fn version(member: &Member) -> Option<&str> {
    member.manifest.package("version").and_then(Value::as_str)
}
