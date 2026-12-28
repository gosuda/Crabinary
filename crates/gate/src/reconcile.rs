//! `gate reconcile`: removes invalidated and withdrawn grants (D38, D40).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::capability::Capability;
use receipt::grant::{Binding, GrantTable};
use receipt::keys::Pin;
use serde::{Deserialize, Serialize};

use crate::compare::{packaging_line, write_packaging};
use crate::failure::{Failure, read};
use crate::manifest::{Manifest, Population};

#[cfg(test)]
mod tests;

const TABLE: &str = "crates/crabinary/grants.json";
const EPOCHS: &str = "crates/gate/corpus/epochs.json";
pub(crate) const VERSIONS: &str = "crates/gate/corpus/stage_versions.json";
const MANIFEST: &str = "crates/gate/corpus/manifest.json";
const POPULATIONS: &str = "crates/gate/corpus/population";
const PRIVATE: &str = "target/gate/authority";

pub(crate) struct Request<'a> {
    /// The root of the tree.
    pub(crate) root: &'a Path,
    pub(crate) pin: Pin,
    pub(crate) withdraw: Vec<Capability>,
    /// Works on private copies of the authority files and requires no change.
    pub(crate) verify_authority: bool,
}

/// A table row, also the receipt line of its removal.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Row {
    binding: Binding,
    capability: Capability,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Table {
    rows: Vec<Row>,
}

struct Evidence {
    corpus: receipt::digest::Digest,
    population: receipt::digest::Digest,
    version: String,
    epoch: u64,
}

struct Expected {
    evidence: BTreeMap<Capability, Evidence>,
    known: BTreeSet<Capability>,
}

pub(crate) struct Authority {
    pub(crate) table: PathBuf,
    pub(crate) epochs: PathBuf,
}

fn json<T: serde::de::DeserializeOwned>(path: &Path) -> Result<T, Failure> {
    sonic_rs::from_slice(&read(path)?).map_err(|error| Failure::at(path, error))
}

fn populations(root: &Path) -> Result<Vec<Population>, Failure> {
    let directory = root.join(POPULATIONS);
    let entries = std::fs::read_dir(&directory).map_err(|error| Failure::at(&directory, error))?;
    let paths = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Failure::at(&directory, error))?;
    paths
        .iter()
        .filter(|path| path.extension().is_some_and(|kind| kind == "json"))
        .map(|path| Population::load(path))
        .collect()
}

/// The bindings that this tree compiles in. A capability has one only with a
/// population file, a stage version and an explicit epoch.
fn expected(request: &Request<'_>, epochs: &Path) -> Result<Expected, Failure> {
    let manifest = Manifest::load(&request.root.join(MANIFEST))?;
    let epochs: BTreeMap<Capability, u64> = json(epochs)?;
    let versions: BTreeMap<String, String> = json(&request.root.join(VERSIONS))?;
    let mut known: BTreeSet<Capability> = manifest
        .cases
        .values()
        .flat_map(|case| case.capabilities.iter().cloned())
        .collect();
    let mut evidence = BTreeMap::new();
    for population in populations(request.root)? {
        let capability = population.capability;
        known.insert(capability.clone());
        let version = versions.get(capability.owner().name());
        if let Some((version, epoch)) = version.zip(epochs.get(&capability)) {
            let evidence_row = Evidence {
                corpus: manifest.digest,
                population: population.digest,
                version: version.clone(),
                epoch: *epoch,
            };
            evidence.insert(capability, evidence_row);
        }
    }
    Ok(Expected { evidence, known })
}

fn valid_binding(request: &Request<'_>, expected: &Expected, row: &Row) -> bool {
    let Some(evidence) = expected.evidence.get(&row.capability) else {
        return false;
    };
    let binding = Binding::new(
        request.pin,
        row.binding.target().to_owned(),
        evidence.corpus,
        evidence.population,
        evidence.version.clone(),
        evidence.epoch,
    );
    binding == row.binding
}

fn selected(withdraw: &[Capability], expected: &Expected) -> Result<BTreeSet<Capability>, Failure> {
    let mut selected = BTreeSet::new();
    for capability in withdraw {
        let name = String::from(capability.clone());
        if !expected.known.contains(capability) {
            return Err(Failure::tool(format!("unknown capability {name}")));
        }
        if !selected.insert(capability.clone()) {
            return Err(Failure::tool(format!("capability {name} selected twice")));
        }
    }
    Ok(selected)
}

pub(crate) fn replace(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let name = path
        .file_name()
        .and_then(|file| file.to_str())
        .unwrap_or("authority");
    let staged = parent.join(format!(
        ".{name}.tmp-{}",
        platform::process::current_process_id()
    ));
    std::fs::write(&staged, bytes).map_err(|error| Failure::at(&staged, error))?;
    std::fs::rename(&staged, path).map_err(|error| {
        let _ = std::fs::remove_file(&staged);
        Failure::at(path, error)
    })
}

/// Removes rows from the table and returns one receipt line for each. The
/// epochs and every other row stay as they are.
fn remove(request: &Request<'_>, authority: &Authority) -> Result<Vec<String>, Failure> {
    let expected = expected(request, &authority.epochs)?;
    let withdrawn = selected(&request.withdraw, &expected)?;
    let table: Table = canonical::from_slice(&read(&authority.table)?)
        .map_err(|error| Failure::at(&authority.table, error))?;
    let (kept, removed): (Vec<Row>, Vec<Row>) = table.rows.into_iter().partition(|row| {
        !withdrawn.contains(&row.capability) && valid_binding(request, &expected, row)
    });
    if removed.is_empty() {
        return Ok(Vec::new());
    }
    let kept: Vec<_> = kept
        .into_iter()
        .map(|row| (row.capability, row.binding))
        .collect();
    let bytes = GrantTable::new(kept)
        .to_vec()
        .map_err(|error| Failure::at(&authority.table, error))?;
    replace(&authority.table, &bytes)?;
    removed.iter().map(receipt_line).collect()
}

fn receipt_line(row: &Row) -> Result<String, Failure> {
    let bytes = canonical::to_vec(row).map_err(|error| Failure::tool(error.to_string()))?;
    Ok(format!("removed {}", String::from_utf8_lossy(&bytes)))
}

fn private_copy(root: &Path, committed: &Authority) -> Result<Authority, Failure> {
    let directory = root.join(PRIVATE);
    std::fs::create_dir_all(&directory).map_err(|error| Failure::at(&directory, error))?;
    let copy = Authority {
        table: directory.join("grants.json"),
        epochs: directory.join("epochs.json"),
    };
    replace(&copy.table, &read(&committed.table)?)?;
    replace(&copy.epochs, &read(&committed.epochs)?)?;
    Ok(copy)
}

pub(crate) fn committed(root: &Path) -> Authority {
    Authority {
        table: root.join(TABLE),
        epochs: root.join(EPOCHS),
    }
}

/// Copies the committed authority files to `target/gate/authority/` (D40).
pub(crate) fn private_authority(root: &Path) -> Result<Authority, Failure> {
    private_copy(root, &committed(root))
}

/// Copies the committed authority files and returns the private table (D40).
pub(crate) fn private_table(root: &Path) -> Result<PathBuf, Failure> {
    Ok(private_authority(root)?.table)
}

pub(crate) fn check_packaging(committed: &Authority) -> Result<(), Failure> {
    packaging_line(&read(&committed.table)?)?;
    Ok(())
}

fn reconcile_committed(
    request: &Request<'_>,
    committed: &Authority,
) -> Result<Vec<String>, Failure> {
    let packaging = std::env::var_os("CRABINARY_ADAPTER_PATH").is_some();
    if packaging {
        check_packaging(committed)?;
    }
    let lines = remove(request, committed)?;
    if packaging {
        write_packaging(request.root, &read(&committed.table)?)?;
    }
    Ok(lines)
}

fn reconcile_verified(
    request: &Request<'_>,
    committed: &Authority,
) -> Result<Vec<String>, Failure> {
    let copy = private_copy(request.root, committed)?;
    let lines = remove(request, &copy)?;
    if read(&copy.table)? != read(&committed.table)? {
        return Err(Failure::finding(format!(
            "the committed grant table differs from the reconciled one: {}",
            lines.join(", ")
        )));
    }
    Ok(lines)
}

pub(crate) fn reconcile(request: &Request<'_>) -> Result<Vec<String>, Failure> {
    let committed = committed(request.root);
    if request.verify_authority {
        reconcile_verified(request, &committed)
    } else {
        reconcile_committed(request, &committed)
    }
}
