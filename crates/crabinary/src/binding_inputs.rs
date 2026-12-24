//! The expected bindings of the committed corpus tree (D38). `build.rs`
//! compiles them into `crab`, and the tests run the same code on fixtures.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use receipt::canonical::{self, CanonicalError};
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding};
use receipt::keys::Pin;

/// A capability, the corpus and population digests of its evidence, the stage
/// version, its epoch and whether `epochs.json` holds that epoch. The
/// compilation target enters when the rows are built, not when the corpus
/// tree is read.
pub type Row = (String, Digest, Digest, String, u64, bool);

/// What the corpus tree gives this build.
pub struct Inputs {
    /// The corpus manifest digest, when the tree holds a manifest.
    pub corpus: Option<Digest>,
    /// One row per population file with a stage version, in capability order.
    pub rows: Vec<Row>,
}

struct Tree {
    corpus: Option<Digest>,
    epochs: BTreeMap<Capability, u64>,
    versions: BTreeMap<String, String>,
}

fn at(path: &Path, error: impl std::fmt::Display) -> String {
    format!("{}: {error}", path.display())
}

fn bytes(path: &Path) -> Result<Vec<u8>, String> {
    std::fs::read(path).map_err(|error| at(path, error))
}

fn digest(path: &Path) -> Result<Digest, String> {
    canonical::digest_json(&bytes(path)?).map_err(|error| at(path, error))
}

fn object<V>(path: &Path, parse: fn(&[u8]) -> Result<V, CanonicalError>) -> Result<V, String> {
    parse(&bytes(path)?).map_err(|error| at(path, error))
}

fn population_files(directory: &Path) -> Result<Vec<PathBuf>, String> {
    let mut files = Vec::new();
    for entry in std::fs::read_dir(directory).map_err(|error| at(directory, error))? {
        let path = entry.map_err(|error| at(directory, error))?.path();
        if path.extension().is_some_and(|kind| kind == "json") {
            files.push(path);
        }
    }
    Ok(files)
}

/// The row of one population file, or `None` for an owner without a version.
/// A capability without an epoch entry has the prospective epoch 1.
fn row(tree: &Tree, path: &Path) -> Result<Option<(Capability, Row)>, String> {
    let name = path.file_stem().and_then(|stem| stem.to_str());
    let name = name.ok_or_else(|| at(path, "not a capability name"))?;
    let capability: Capability = name.parse().map_err(|error| at(path, error))?;
    let population = digest(path)?;
    let Some(version) = tree.versions.get(capability.owner().name()) else {
        return Ok(None);
    };
    let corpus = tree
        .corpus
        .ok_or_else(|| at(path, "no corpus manifest to bind"))?;
    let epoch = tree.epochs.get(&capability);
    let row = (
        name.to_owned(),
        corpus,
        population,
        version.clone(),
        epoch.copied().unwrap_or(1),
        epoch.is_some(),
    );
    Ok(Some((capability, row)))
}

/// Builds the compiled binding rows of the bootstrap compilation target.
/// Foreign target evidence enters only after the corpus records it; it is not
/// manufactured from a bootstrap measurement.
///
/// # Errors
///
/// A binding cannot be written as canonical JSON.
pub fn bootstrap_rows(
    rows: &[Row],
    pin: Pin,
) -> Result<Vec<(String, &'static str, String, bool)>, String> {
    let mut built = Vec::new();
    for (capability, corpus, population, version, epoch, explicit) in rows {
        let binding = Binding::new(
            pin,
            BOOTSTRAP_TARGET.to_owned(),
            *corpus,
            *population,
            version.clone(),
            *epoch,
        );
        let binding = canonical::to_vec(&binding).map_err(|error| error.to_string())?;
        let binding = String::from_utf8(binding).map_err(|error| error.to_string())?;
        built.push((capability.clone(), BOOTSTRAP_TARGET, binding, *explicit));
    }
    Ok(built)
}

/// Reads the corpus directory: the manifest, the population files, the epochs
/// and the stage versions. It reads no grant table.
///
/// # Errors
///
/// A file of the tree cannot be read or does not parse, or a population has
/// an owner with a version and the tree has no manifest.
pub fn read(corpus: &Path) -> Result<Inputs, String> {
    let manifest = corpus.join("manifest.json");
    let manifest = match manifest.try_exists() {
        Ok(false) => None,
        _ => Some(digest(&manifest)?),
    };
    let tree = Tree {
        corpus: manifest,
        epochs: object(&corpus.join("epochs.json"), canonical::from_slice)?,
        versions: object(&corpus.join("stage_versions.json"), canonical::from_slice)?,
    };
    let mut rows = BTreeMap::new();
    for path in population_files(&corpus.join("population"))? {
        rows.extend(row(&tree, &path)?);
    }
    Ok(Inputs {
        corpus: manifest,
        rows: rows.into_values().collect(),
    })
}
