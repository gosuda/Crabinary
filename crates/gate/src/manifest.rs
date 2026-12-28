//! The corpus manifest and the population files (D38, D39).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Component, Path, PathBuf};

use receipt::canonical;
use receipt::capability::{Capability, Owner};
use receipt::digest::Digest;
use serde::de::DeserializeOwned;
use serde::{Deserialize, Serialize};

use crate::failure::{Failure, read};

#[cfg(test)]
mod tests;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum Kind {
    Crate,
    Generated,
    Ui,
    Cargo,
    Traces,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Exclusion {
    #[serde(rename = "reference fails")]
    ReferenceFails,
    #[serde(rename = "LLVM-only expectation")]
    LlvmOnlyExpectation,
    #[serde(rename = "harness conflict")]
    HarnessConflict,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Case {
    pub(crate) id: String,
    pub(crate) kind: Kind,
    pub(crate) path: String,
    pub(crate) digest: Digest,
    pub(crate) capabilities: Vec<Capability>,
    pub(crate) exclusion: Option<Exclusion>,
    pub(crate) lock: Option<String>,
    pub(crate) lock_digest: Option<Digest>,
    pub(crate) directives_digest: Option<Digest>,
}

/// A file named by a manifest, with the digest of its bytes.
#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Listed {
    pub(crate) digest: Digest,
    pub(crate) path: String,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Mapping {
    pub(crate) reference: Listed,
    pub(crate) candidate: Listed,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Document {
    pub(crate) cases: Vec<Case>,
    #[serde(default)]
    pub(crate) journals: BTreeMap<String, Digest>,
    #[serde(default)]
    pub(crate) sources: BTreeMap<String, String>,
    pub(crate) outcomes: Option<BTreeMap<String, Mapping>>,
}

/// A corpus manifest whose listed files have the listed digests.
#[derive(Debug)]
pub(crate) struct Manifest {
    directory: PathBuf,
    pub(crate) digest: Digest,
    pub(crate) cases: BTreeMap<String, Case>,
    pub(crate) journals: BTreeMap<String, Digest>,
    pub(crate) outcomes: Option<BTreeMap<String, Mapping>>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Member {
    pub(crate) id: String,
    pub(crate) exclusion: Option<Exclusion>,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct PopulationDocument {
    kind: String,
    version: u64,
    capability: Capability,
    cases: Vec<Member>,
}

#[derive(Debug)]
pub(crate) struct Population {
    pub(crate) capability: Capability,
    pub(crate) digest: Digest,
    pub(crate) cases: Vec<Member>,
}

/// Capabilities generated later: S3 task 26 owns the four omitted variants
/// (`debug-vars`, `debug-vars-optimized`, `inline-asm`, `global-asm`).
const LATER_GENERATE: [&str; 4] = [
    "debug-vars",
    "debug-vars-optimized",
    "inline-asm",
    "global-asm",
];

/// Returns the S1 populations, covering cases of every kind: the distinct
/// `Generate` capabilities named by `cases`, excluding the four omitted
/// variants that S3 task 26 owns (`debug-vars`, `debug-vars-optimized`,
/// `inline-asm`, `global-asm`).
pub(crate) fn s1_populations<'a>(
    cases: impl IntoIterator<Item = &'a Case>,
) -> BTreeSet<Capability> {
    cases
        .into_iter()
        .flat_map(|case| &case.capabilities)
        .filter(|capability| capability.owner() == Owner::Generate)
        .filter(|capability| !LATER_GENERATE.contains(&capability.name()))
        .cloned()
        .collect()
}

/// Parses `bytes` and returns the digest of their canonical form.
fn parse<T: DeserializeOwned>(path: &Path, bytes: &[u8]) -> Result<(T, Digest), Failure> {
    let digest = canonical::digest_json(bytes).map_err(|error| Failure::at(path, error))?;
    let document = sonic_rs::from_slice(bytes).map_err(|error| Failure::at(path, error))?;
    Ok((document, digest))
}

/// Returns the bytes of the file `name` below `directory` if they have `digest`.
pub(crate) fn listed(directory: &Path, name: &str, digest: Digest) -> Result<Vec<u8>, Failure> {
    let relative = Path::new(name)
        .components()
        .all(|part| matches!(part, Component::Normal(_)));
    if !relative {
        return Err(Failure::tool(format!("{name}: not a relative path")));
    }
    let bytes = read(&directory.join(name))?;
    if Digest::of(&bytes) != digest {
        return Err(Failure::tool(format!(
            "{name}: bytes differ from the listed digest"
        )));
    }
    Ok(bytes)
}

fn verify_lock(directory: &Path, case: &Case) -> Result<(), Failure> {
    match (&case.lock, case.lock_digest) {
        (Some(lock), Some(digest)) if case.kind == Kind::Crate => {
            listed(directory, lock, digest).map(drop)
        }
        (None, None) if case.kind != Kind::Crate || case.exclusion.is_some() => Ok(()),
        _ => Err(Failure::tool("wrong lock and lock_digest")),
    }
}

fn verify_directives(directory: &Path, case: &Case) -> Result<(), Failure> {
    match case.directives_digest {
        Some(digest) if case.kind == Kind::Ui => {
            let name = format!("{}.directives.json", case.path);
            listed(directory, &name, digest).map(drop)
        }
        None if case.kind != Kind::Ui => Ok(()),
        _ => Err(Failure::tool("wrong directives_digest")),
    }
}

fn verify_case(directory: &Path, case: &Case) -> Result<(), Failure> {
    listed(directory, &case.path, case.digest)
        .and_then(|_| verify_lock(directory, case))
        .and_then(|()| verify_directives(directory, case))
        .map_err(|failure| Failure::tool(format!("case {}: {}", case.id, failure.message)))
}

fn index(directory: &Path, cases: Vec<Case>) -> Result<BTreeMap<String, Case>, Failure> {
    let mut indexed = BTreeMap::new();
    for case in cases {
        verify_case(directory, &case)?;
        if let Some(previous) = indexed.insert(case.id.clone(), case) {
            return Err(Failure::tool(format!("case {}: listed twice", previous.id)));
        }
    }
    Ok(indexed)
}

fn verify_corpora(directory: &Path, document: &Document) -> Result<(), Failure> {
    let unknown = document
        .sources
        .keys()
        .find(|corpus| !matches!(corpus.as_str(), "ui" | "cargo" | "traces"));
    if let Some(corpus) = unknown {
        return Err(Failure::tool(format!("unknown source corpus {corpus}")));
    }
    for (set, digest) in &document.journals {
        listed(directory, &format!("journal/{set}.json"), *digest)?;
    }
    Ok(())
}

impl Manifest {
    pub(crate) fn load(path: &Path) -> Result<Manifest, Failure> {
        let directory = path.parent().unwrap_or(Path::new("")).to_path_buf();
        let (document, digest) = parse::<Document>(path, &read(path)?)?;
        verify_corpora(&directory, &document)?;
        let cases = index(&directory, document.cases)?;
        Ok(Manifest {
            directory,
            digest,
            cases,
            journals: document.journals,
            outcomes: document.outcomes,
        })
    }

    pub(crate) fn directory(&self) -> &Path {
        &self.directory
    }
}

fn unlisted(id: &str) -> Failure {
    Failure::tool(format!("population names unlisted case {id}"))
}

fn reconcile_members(
    cases: &[Member],
    expected: &mut BTreeMap<&str, Option<Exclusion>>,
) -> Result<(), Failure> {
    for member in cases {
        let exclusion = expected
            .remove(member.id.as_str())
            .ok_or_else(|| unlisted(&member.id))?;
        if exclusion != member.exclusion {
            return Err(Failure::finding(format!(
                "population difference: different exclusion of case {}",
                member.id
            )));
        }
    }
    Ok(())
}

impl Population {
    pub(crate) fn load(path: &Path) -> Result<Population, Failure> {
        let (document, digest) = parse::<PopulationDocument>(path, &read(path)?)?;
        if document.kind != "population" || document.version != 1 {
            return Err(Failure::at(path, "not a population file of version 1"));
        }
        if path.file_stem().and_then(|stem| stem.to_str())
            != Some(String::from(document.capability.clone()).as_str())
        {
            return Err(Failure::at(
                path,
                "named for another capability than it holds",
            ));
        }
        let mut seen = BTreeSet::new();
        let twice = document.cases.iter().find(|case| !seen.insert(&case.id));
        if let Some(case) = twice {
            return Err(Failure::at(path, format!("case {} listed twice", case.id)));
        }
        Ok(Population {
            capability: document.capability,
            digest,
            cases: document.cases,
        })
    }

    /// Compares the file with the manifest records that name the capability
    /// (Promotion and revocation rule 11). An unlisted case is refused; a
    /// missing case or another exclusion is a difference.
    pub(crate) fn reconcile(&self, manifest: &Manifest) -> Result<(), Failure> {
        let mut expected: BTreeMap<&str, Option<Exclusion>> = manifest
            .cases
            .values()
            .filter(|case| case.capabilities.contains(&self.capability))
            .map(|case| (case.id.as_str(), case.exclusion))
            .collect();
        reconcile_members(&self.cases, &mut expected)?;
        if let Some(id) = expected.keys().next() {
            return Err(Failure::finding(format!(
                "population difference: missing case {id}"
            )));
        }
        Ok(())
    }
}
