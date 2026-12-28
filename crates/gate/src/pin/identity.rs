//! The read-only pin-identity check over the corpus manifest.
//!
//! It runs before any product build: it reads the pinned `rustc` and
//! `cargo` version output and validates the journals and population
//! files that `crates/gate/corpus/manifest.json` names. It starts no
//! `crab` process and writes nothing.

use std::collections::BTreeSet;
use std::fmt;
use std::path::{Path, PathBuf};

use platform::host::{PIN_VERSION, RUSTC_COMMIT, RUSTC_HEADER};
use receipt::digest::Digest;
use receipt::keys::Pin;
use serde::Deserialize;
use serde::de::{self, IgnoredAny, MapAccess, Visitor};

use super::{toolchain, version_output};
use crate::failure::Failure;
use crate::manifest::{Kind, Manifest, Population, listed, s1_populations};

#[cfg(test)]
mod tests;

const HOST: &str = "x86_64-unknown-linux-gnu";
const CARGO_COMMIT: &str = "6b5fa4792519f6f5da5af5cc67d7f00ae8170532";
const CARGO_HEADER: &str = "cargo 1.101.0 (6b5fa4792 2026-12-16)";

struct Version<'a> {
    header: &'a str,
    commit: &'a str,
    release: &'a str,
    host: &'a str,
}

/// The value of the `<name>:` line of a `-vV` output, without the name.
fn field<'a>(lines: &[&'a str], name: &str) -> Option<&'a str> {
    lines
        .iter()
        .copied()
        .find_map(|line| line.strip_prefix(name).map(str::trim))
}

/// Parses the `commit-hash`, `release` and `host` lines of a `-vV` output
/// and keeps its first line.
fn parse_version<'a>(bytes: &'a [u8], tool: &str) -> Result<Version<'a>, Failure> {
    let text = std::str::from_utf8(bytes)
        .map_err(|error| Failure::tool(format!("{tool} -vV: {error}")))?;
    let lines: Vec<&str> = text.lines().collect();
    let value = |name: &str| {
        field(&lines, name).ok_or_else(|| Failure::tool(format!("{tool} -vV: no {name} line")))
    };
    Ok(Version {
        header: lines.first().copied().unwrap_or_default(),
        commit: value("commit-hash:")?,
        release: value("release:")?,
        host: value("host:")?,
    })
}

/// Requires `version` to be the pinned release, host and commit of `tool`.
fn require_version(
    tool: &str,
    version: &Version,
    header: &str,
    commit: &str,
) -> Result<(), Failure> {
    let fields = [
        (version.header == header, "header"),
        (version.commit == commit, "commit-hash"),
        (version.release == PIN_VERSION, "release"),
        (version.host == HOST, "host"),
    ];
    for (matches, name) in fields {
        if !matches {
            return Err(Failure::finding(format!(
                "{tool} {name} differs from the pin"
            )));
        }
    }
    Ok(())
}

/// Runs the pinned `rustc` and `cargo` with `-vV`, checks both against
/// the pin, and returns the D38 pin digest of the raw `rustc` output.
fn versions() -> Result<Pin, Failure> {
    let directory = toolchain()?;
    let rustc = version_output(&platform::artifact::toolchain_executable(
        &directory, "rustc",
    ))?;
    let cargo = version_output(&platform::artifact::toolchain_executable(
        &directory, "cargo",
    ))?;
    require_version(
        "rustc",
        &parse_version(&rustc, "rustc")?,
        RUSTC_HEADER,
        RUSTC_COMMIT,
    )?;
    require_version(
        "cargo",
        &parse_version(&cargo, "cargo")?,
        CARGO_HEADER,
        CARGO_COMMIT,
    )?;
    Ok(Pin::new(Digest::of(&rustc)))
}

/// The keys of one JSON object, rejecting a repeated key.
struct Keys(BTreeSet<String>);

impl Keys {
    /// Inserts `key`, returning it without cloning if it is already present.
    fn insert(&mut self, key: String) -> Result<(), String> {
        if self.0.contains(&key) {
            return Err(key);
        }
        self.0.insert(key);
        Ok(())
    }
}

struct KeysVisit;

impl<'de> Visitor<'de> for KeysVisit {
    type Value = Keys;

    fn expecting(&self, formatter: &mut fmt::Formatter<'_>) -> fmt::Result {
        formatter.write_str("a JSON object")
    }

    fn visit_map<A>(self, mut access: A) -> Result<Keys, A::Error>
    where
        A: MapAccess<'de>,
    {
        let mut keys = Keys(BTreeSet::new());
        while let Some(key) = access.next_key::<String>()? {
            keys.insert(key)
                .map_err(|duplicate| de::Error::custom(format!("duplicate case {duplicate}")))?;
            access.next_value::<IgnoredAny>()?;
        }
        Ok(keys)
    }
}

impl<'de> Deserialize<'de> for Keys {
    fn deserialize<D>(deserializer: D) -> Result<Keys, D::Error>
    where
        D: serde::Deserializer<'de>,
    {
        deserializer.deserialize_map(KeysVisit)
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct CratesJournal {
    cases: Keys,
}

fn crates_keys(path: &Path, bytes: &[u8]) -> Result<BTreeSet<String>, Failure> {
    let journal: CratesJournal =
        sonic_rs::from_slice(bytes).map_err(|error| Failure::at(path, error))?;
    Ok(journal.cases.0)
}

fn generated_keys(path: &Path, bytes: &[u8]) -> Result<BTreeSet<String>, Failure> {
    let keys: Keys = sonic_rs::from_slice(bytes).map_err(|error| Failure::at(path, error))?;
    Ok(keys.0)
}

/// Requires the journal case set of `set` to name exactly the expected
/// set: the manifest cases of that kind, locked cases only for the
/// crates set.
fn require_journal(manifest: &Manifest, set: &str, kind: Kind) -> Result<(), Failure> {
    let digest = manifest
        .journals
        .get(set)
        .ok_or_else(|| Failure::finding(format!("missing journal for set {set}")))?;
    let name = format!("journal/{set}.json");
    let path = manifest.directory().join(&name);
    let bytes = listed(manifest.directory(), &name, *digest)?;
    let actual = if kind == Kind::Crate {
        crates_keys(&path, &bytes)?
    } else {
        generated_keys(&path, &bytes)?
    };
    let expected: BTreeSet<String> = manifest
        .cases
        .values()
        .filter(|case| case.kind == kind && (kind != Kind::Crate || case.lock.is_some()))
        .map(|case| case.id.clone())
        .collect();
    require_exact(set, &expected, &actual)
}

/// Requires `actual` to equal `expected`, naming each case that is
/// missing from `actual` or extra in it.
fn require_exact(
    set: &str,
    expected: &BTreeSet<String>,
    actual: &BTreeSet<String>,
) -> Result<(), Failure> {
    let missing = expected.difference(actual).next();
    let extra = actual.difference(expected).next();
    let detail = match (missing, extra) {
        (None, None) => return Ok(()),
        (Some(missing), None) => format!("missing {missing}"),
        (None, Some(extra)) => format!("extra {extra}"),
        (Some(missing), Some(extra)) => format!("missing {missing}; extra {extra}"),
    };
    Err(Failure::finding(format!(
        "journal {set} case set differs: {detail}"
    )))
}

/// The `.json` files below `population/`, in path order.
fn population_files(directory: &Path) -> Result<Vec<PathBuf>, Failure> {
    let folder = directory.join("population");
    let entries = match std::fs::read_dir(&folder) {
        Ok(entries) => entries,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(Vec::new()),
        Err(error) => return Err(Failure::at(&folder, error)),
    };
    let mut paths: Vec<PathBuf> = entries
        .map(|entry| entry.map(|entry| entry.path()))
        .collect::<Result<Vec<_>, _>>()
        .map_err(|error| Failure::at(&folder, error))?;
    paths.retain(|path| path.extension().is_some_and(|kind| kind == "json"));
    paths.sort();
    Ok(paths)
}

/// Requires one population file for each required capability, no file
/// for a capability no case names, and exact membership of each file.
fn require_populations(manifest: &Manifest) -> Result<(), Failure> {
    let mut required = s1_populations(manifest.cases.values());
    for path in population_files(manifest.directory())? {
        let population = Population::load(&path)?;
        if !manifest
            .cases
            .values()
            .any(|case| case.capabilities.contains(&population.capability))
        {
            return Err(Failure::finding(format!(
                "population file for unnamed capability {}",
                String::from(population.capability.clone())
            )));
        }
        population.reconcile(manifest)?;
        required.remove(&population.capability);
    }
    if let Some(missing) = required.iter().next() {
        return Err(Failure::finding(format!(
            "missing population file for {}",
            String::from(missing.clone())
        )));
    }
    Ok(())
}

/// `gate corpus pin-identity <manifest>`: checks the pin and the
/// required journals and populations of `manifest`, read-only.
pub(crate) fn check(manifest_path: &Path) -> Result<Pin, Failure> {
    let pin = versions()?;
    let manifest = Manifest::load(manifest_path)?;
    require_journal(&manifest, "crates", Kind::Crate)?;
    require_journal(&manifest, "generated", Kind::Generated)?;
    require_populations(&manifest)?;
    Ok(pin)
}
