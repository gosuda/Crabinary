//! The members are exactly the crates of the present delivery stage.

use std::collections::BTreeMap;
use std::path::Path;

use toml::{Table, Value};

use super::Finding;
use super::tables::Row;
use super::tree::Tree;
use crate::failure::{self, Failure};

const RULE: &str = "members";
const STAGE: &str = "crates/gate/stage";
/// The record that decides whether `assemble` starts at S3.
const RECORD: &str = "crates/gate/measurements/s3.toml";
const VERSIONS: &str = "crates/gate/corpus/stage_versions.json";
/// The crate that the loader decision moves, and its earlier first stage.
const LOADER_CRATE: &str = "assemble";
const LOADER_STAGE: u8 = 3;

/// The completed loader decision of the S3 record.
#[derive(Default)]
struct Loader {
    decision: Option<String>,
    added: Option<bool>,
}

impl Loader {
    fn built(&self) -> bool {
        self.decision.as_deref() == Some("build loader") && self.added == Some(true)
    }
}

pub(super) fn check(tree: &Tree, rows: &[Row], findings: &mut Vec<Finding>) -> Result<(), Failure> {
    let stage = stage(&tree.root)?;
    let loader = loader(&tree.root)?;
    for row in rows {
        check_row(tree, row, stage, &loader, findings);
    }
    check_record(tree, &loader, findings)
}

fn check_row(tree: &Tree, row: &Row, stage: u8, loader: &Loader, findings: &mut Vec<Finding>) {
    let early = row.name == LOADER_CRATE && loader.built();
    let first = if early { LOADER_STAGE } else { row.first };
    let member = tree.members.iter().find(|member| member.name == row.name);
    let name = row.name;
    if member.is_some() == (first <= stage) {
        return;
    }
    let detail = match member {
        Some(_) => format!("`{name}` starts at S{first}, and the stage is S{stage}"),
        None => format!("`{name}` of S{first} is not a member at S{stage}"),
    };
    let line = tree.workspace.line_of("members");
    findings.push(Finding::new(&tree.workspace.path, line, RULE, detail));
}

/// A decision records the creation flag, and a created loader its stage version.
fn check_record(tree: &Tree, loader: &Loader, findings: &mut Vec<Finding>) -> Result<(), Failure> {
    if loader.decision.is_some() && loader.added.is_none() {
        let detail = "the decision `d10` has no `loader_added`";
        findings.push(Finding::new(Path::new(RECORD), 1, RULE, detail));
    }
    if loader.built() && !versioned(&tree.root)? {
        let detail = format!("the created `{LOADER_CRATE}` has no stage version entry");
        findings.push(Finding::new(Path::new(VERSIONS), 1, RULE, detail));
    }
    Ok(())
}

fn versioned(root: &Path) -> Result<bool, Failure> {
    let path = root.join(VERSIONS);
    if !path.exists() {
        return Ok(false);
    }
    let entries: BTreeMap<String, String> =
        sonic_rs::from_slice(&failure::read(&path)?).map_err(|error| Failure::at(&path, error))?;
    Ok(entries.contains_key(LOADER_CRATE))
}

/// The number of the stage id, whose bytes are exactly `S0` to `S10`.
fn stage(root: &Path) -> Result<u8, Failure> {
    let path = root.join(STAGE);
    let bytes = failure::read(&path)?;
    (0..=10)
        .find(|number| bytes == format!("S{number}").as_bytes())
        .ok_or_else(|| Failure::at(&path, "not a delivery stage id"))
}

/// An absent record decides nothing.
fn loader(root: &Path) -> Result<Loader, Failure> {
    let path = root.join(RECORD);
    if !path.exists() {
        return Ok(Loader::default());
    }
    let bytes = failure::read(&path)?;
    let text = String::from_utf8(bytes).map_err(|error| Failure::at(&path, error))?;
    let table: Table = text.parse().map_err(|error| Failure::at(&path, error))?;
    let decision = table.get("d10").and_then(Value::as_str);
    Ok(Loader {
        decision: decision.map(str::to_owned),
        added: table.get("loader_added").and_then(Value::as_bool),
    })
}

#[cfg(test)]
mod tests {
    use crate::fixture::Scratch;
    use crate::scan_manifests::tests::{advance, clean, code, manifest, rules, workspace};

    const RECORD: &str = "crates/gate/measurements/s3.toml";

    #[test]
    fn a_later_stage_crate_fails() {
        assert_a_later_stage_crate_fails();
    }

    fn assert_a_later_stage_crate_fails() {
        let tree = clean();
        add(&tree, "derive");
        assert_eq!(rules(&tree), ["members"]);
        assert_eq!(code(&tree), 1);
    }

    #[test]
    fn a_missing_required_crate_fails() {
        assert_a_missing_required_crate_fails();
    }

    fn assert_a_missing_required_crate_fails() {
        let tree = clean();
        tree.write("Cargo.toml", &workspace(&["receipt", "gate"]));
        let lock = std::fs::read_to_string(tree.path().join("Cargo.lock")).unwrap();
        let crabinary = "[[package]]\nname = \"crabinary\"\nversion = \"0.1.0\"\n";
        tree.write("Cargo.lock", &lock.replace(crabinary, ""));
        assert_eq!(rules(&tree), ["members"]);
        assert_eq!(code(&tree), 1);
    }

    #[test]
    fn an_absent_or_inexact_stage_is_a_tool_error() {
        assert_an_absent_or_inexact_stage_is_a_tool_error();
    }

    fn assert_an_absent_or_inexact_stage_is_a_tool_error() {
        for stage in ["S0\n", "S00", "S11", ""] {
            let tree = clean();
            tree.write("crates/gate/stage", stage);
            assert_eq!(code(&tree), 2, "{stage:?}");
        }
        let tree = clean();
        let removed = std::fs::remove_file(tree.path().join("crates/gate/stage"));
        assert!(removed.is_ok(), "{removed:?}");
        assert_eq!(code(&tree), 2);
    }

    #[test]
    fn assemble_starts_at_s3_only_with_a_created_loader() {
        assert_assemble_starts_at_s3_only_with_a_created_loader();
    }

    fn assert_assemble_starts_at_s3_only_with_a_created_loader() {
        let tree = clean();
        advance(&tree, 3);
        assert_eq!(rules(&tree), Vec::<&str>::new());
        tree.write(RECORD, "d10 = \"build loader\"\nloader_added = false\n");
        assert_eq!(rules(&tree), Vec::<&str>::new());
        add(&tree, "assemble");
        assert_eq!(rules(&tree), ["members"]);
        advance(&tree, 3);
        tree.write(RECORD, "d10 = \"build loader\"\n");
        assert_eq!(rules(&tree), ["members"]);
        tree.write(RECORD, "d10 = \"build loader\"\nloader_added = true\n");
        assert_eq!(rules(&tree), ["members", "members"]);
    }

    #[test]
    fn a_created_loader_keeps_its_member_and_version() {
        assert_a_created_loader_keeps_its_member_and_version();
    }

    fn assert_a_created_loader_keeps_its_member_and_version() {
        let tree = clean();
        advance(&tree, 3);
        tree.write(RECORD, "d10 = \"build loader\"\nloader_added = true\n");
        add(&tree, "assemble");
        assert_eq!(rules(&tree), ["members"]);
        let versions = "crates/gate/corpus/stage_versions.json";
        tree.write(versions, "{\"assemble\":\"0.1.0\"}");
        assert_eq!(rules(&tree), Vec::<&str>::new());
    }

    /// Writes the member `name` and appends it to the member list.
    fn add(tree: &Scratch, name: &str) {
        tree.write(&format!("crates/{name}/Cargo.toml"), &manifest(name));
        tree.write(&format!("crates/{name}/src/lib.rs"), "");
        super::super::tests::append(
            tree,
            "Cargo.lock",
            &format!("[[package]]\nname = \"{name}\"\nversion = \"0.1.0\"\n"),
        );
        let root = std::fs::read_to_string(tree.path().join("Cargo.toml")).unwrap_or_default();
        let open = root.strip_suffix("]\n").unwrap_or(&root);
        tree.write("Cargo.toml", &format!("{open}, \"crates/{name}\"]\n"));
    }
}
