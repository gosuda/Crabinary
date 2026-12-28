//! Source replacement and the authorized packages of the lockfile.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::Command;

use serde::Deserialize;
use toml::{Table, Value};

use super::Finding;
use super::names;
use super::tree::Tree;
use crate::failure::Failure;

const REPLACEMENT: &str = "source replacement";
const PACKAGES: &str = "authorized packages";
const HEADING: &str = "## Authorized dependencies";
const HEADER: [&str; 5] = ["crate", "version", "licence", "checksum", "requirement"];

/// Checksum by crate name and version.
pub(super) type Authorized = BTreeMap<(String, String), String>;

/// Parses the table "Authorized dependencies".
pub(super) fn authorized(constraints: &(PathBuf, String)) -> Result<Authorized, Failure> {
    let (path, text) = constraints;
    let malformed = || {
        Failure::tool(format!(
            "{}: table \"Authorized dependencies\" is missing or malformed",
            path.display()
        ))
    };
    let mut rows = text
        .lines()
        .skip_while(|line| line.trim() != HEADING)
        .skip(1)
        .skip_while(|line| line.trim().is_empty() || !line.starts_with(['|', '#']))
        .take_while(|line| line.starts_with('|'));
    let header = rows.next().and_then(cells).ok_or_else(malformed)?;
    if header != HEADER {
        return Err(malformed());
    }
    rows.next().ok_or_else(malformed)?;
    let mut authorized = Authorized::new();
    for line in rows {
        let [name, version, _, checksum, _] =
            <[String; 5]>::try_from(cells(line).ok_or_else(malformed)?).map_err(|_| malformed())?;
        if authorized.insert((name, version), checksum).is_some() {
            return Err(malformed());
        }
    }
    Ok(authorized)
}

fn cells(line: &str) -> Option<Vec<String>> {
    let inner = line.trim_end().strip_prefix('|')?.strip_suffix('|')?;
    let cell = |cell: &str| cell.trim().trim_matches('`').to_owned();
    Some(inner.split('|').map(cell).collect())
}

pub(super) fn check(
    tree: &Tree,
    authorized: &Authorized,
    findings: &mut Vec<Finding>,
) -> Result<(), Failure> {
    check_replacement(tree, findings);
    check_lock(tree, authorized, findings)
}

fn check_replacement(tree: &Tree, findings: &mut Vec<Finding>) {
    let config = &tree.config;
    let sources = config.table.get("source").and_then(Value::as_table);
    let replaced = sources
        .and_then(|sources| sources.get("crates-io")?.get("replace-with"))
        .is_some();
    if !replaced {
        let detail = "crates.io is not replaced by `vendor/`";
        findings.push(Finding::new(&config.path, 1, REPLACEMENT, detail));
    }
    for (name, source) in sources.into_iter().flatten() {
        if let Some(target) = stray_target(source, sources) {
            let line = config.line_of(name);
            let detail = format!("source `{name}` points to `{target}`, not `vendor/`");
            findings.push(Finding::new(&config.path, line, REPLACEMENT, detail));
        }
    }
}

/// Where `source` leads when that is not the vendored directory.
fn stray_target(source: &Value, sources: Option<&Table>) -> Option<String> {
    if let Some(directory) = source.get("directory") {
        let directory = directory.as_str().unwrap_or_default();
        let vendored = matches!(directory, "vendor" | "vendor/");
        return (!vendored).then(|| directory.to_owned());
    }
    let next = source.get("replace-with")?.as_str().unwrap_or_default();
    let target = sources.and_then(|sources| sources.get(next));
    let is_directory = target.is_some_and(|target| target.get("directory").is_some());
    (!is_directory).then(|| next.to_owned())
}

fn check_lock(
    tree: &Tree,
    authorized: &Authorized,
    findings: &mut Vec<Finding>,
) -> Result<(), Failure> {
    let locked = lock_inventory(tree, authorized, findings);
    match metadata_inventory(&tree.root)? {
        MetadataOutcome::Inventory(metadata) => {
            compare_inventories(tree, authorized, &locked, &metadata, findings);
        }
        MetadataOutcome::Rejected(detail) => {
            let detail = format!("pinned metadata does not resolve the workspace: {detail}");
            findings.push(Finding::new(&tree.lock.path, 1, PACKAGES, detail));
            compare_authorized(tree, authorized, &locked, findings);
        }
    }
    Ok(())
}

fn lock_inventory(tree: &Tree, authorized: &Authorized, findings: &mut Vec<Finding>) -> Inventory {
    let lock = &tree.lock;
    let packages = lock.table.get("package").and_then(Value::as_array);
    let mut cranelift: BTreeMap<&str, &str> = BTreeMap::new();
    let mut inventory = Inventory::new();
    for package in packages.into_iter().flatten() {
        let text = |key: &str| package.get(key).and_then(Value::as_str);
        let name = text("name").unwrap_or_default();
        let version = text("version").unwrap_or_default();
        let line = lock.line_of(&format!("name = \"{name}\""));
        let mut report =
            |rule, detail: String| findings.push(Finding::new(&lock.path, line, rule, detail));
        if names::llvm_binding(name) {
            report(names::LLVM, format!("`{name}` is an LLVM binding crate"));
        }
        let previous = name
            .starts_with("cranelift-")
            .then(|| cranelift.insert(name, version));
        if previous
            .flatten()
            .is_some_and(|previous| previous != version)
        {
            report("one cranelift version", format!("two versions of `{name}`"));
        }
        let member = text("source").is_none() && tree.members.iter().any(|m| m.name == name);
        let listed = authorized.get(&(name.to_owned(), version.to_owned()));
        let matching = listed.is_some_and(|sum| text("checksum") == Some(sum.as_str()));
        if !member {
            inventory.insert((name.to_owned(), version.to_owned()));
        }
        if !member && !matching {
            let detail = format!("`{name}` {version} is not authorized with this checksum");
            report(PACKAGES, detail);
        }
    }
    inventory
}

type Inventory = BTreeSet<(String, String)>;

#[derive(Deserialize)]
struct Metadata {
    packages: Vec<MetadataPackage>,
    workspace_members: BTreeSet<String>,
}

#[derive(Deserialize)]
struct MetadataPackage {
    id: String,
    name: String,
    version: String,
}

enum MetadataOutcome {
    Inventory(Inventory),
    Rejected(String),
}

/// The non-workspace package keys of pinned offline `cargo metadata`.
fn metadata_inventory(root: &Path) -> Result<MetadataOutcome, Failure> {
    let toolchain = crate::pin::toolchain()?;
    let wrapper = platform::process::transparent_wrapper()
        .map_err(|error| Failure::tool(format!("transparent wrapper: {error}")))?;
    let output = Command::new(platform::artifact::toolchain_executable(
        &toolchain, "cargo",
    ))
    .args([
        "metadata",
        "--locked",
        "--offline",
        "--format-version",
        "1",
        "--all-features",
    ])
    .current_dir(root)
    .env("CARGO_NET_OFFLINE", "true")
    .env(
        "RUSTC",
        platform::artifact::toolchain_executable(&toolchain, "rustc"),
    )
    .env("CARGO_BUILD_RUSTC_WRAPPER", &wrapper)
    .env("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER", &wrapper)
    .output()
    .map_err(|error| Failure::tool(format!("cargo metadata: {error}")))?;
    if !output.status.success() {
        let text = String::from_utf8_lossy(&output.stderr);
        let detail = text
            .lines()
            .find(|line| line.starts_with("error:"))
            .map_or("cargo metadata rejected the workspace", str::trim);
        return Ok(MetadataOutcome::Rejected(detail.to_owned()));
    }
    let metadata: Metadata = sonic_rs::from_slice(&output.stdout)
        .map_err(|error| Failure::tool(format!("cargo metadata JSON: {error}")))?;
    let inventory = metadata
        .packages
        .into_iter()
        .filter(|package| !metadata.workspace_members.contains(&package.id))
        .map(|package| (package.name, package.version))
        .collect();
    Ok(MetadataOutcome::Inventory(inventory))
}

fn compare_inventories(
    tree: &Tree,
    authorized: &Authorized,
    locked: &Inventory,
    metadata: &Inventory,
    findings: &mut Vec<Finding>,
) {
    compare_authorized(tree, authorized, locked, findings);
    if metadata != locked {
        let detail = format!(
            "pinned metadata inventory is not exact: {}",
            difference(locked, metadata)
        );
        findings.push(Finding::new(&tree.lock.path, 1, PACKAGES, detail));
    }
}

fn compare_authorized(
    tree: &Tree,
    authorized: &Authorized,
    locked: &Inventory,
    findings: &mut Vec<Finding>,
) {
    let authorized: Inventory = authorized.keys().cloned().collect();
    if let Some((name, version)) = authorized.difference(locked).next() {
        let detail = format!("authorized inventory has extra `{name}` {version}");
        findings.push(Finding::new(&tree.constraints.0, 1, PACKAGES, detail));
    }
}

fn difference(expected: &Inventory, actual: &Inventory) -> String {
    if let Some((name, version)) = expected.difference(actual).next() {
        return format!("missing `{name}` {version}");
    }
    if let Some((name, version)) = actual.difference(expected).next() {
        return format!("extra `{name}` {version}");
    }
    "keys differ".to_owned()
}
