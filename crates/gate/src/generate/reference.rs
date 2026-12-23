//! The reference-only run of the generated set, before any candidate run
//! (S1 task 17, D38, D39).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::capability::{Capability, Owner};
use receipt::digest::Digest;
use serde::Serialize;

use crate::failure::{Failure, read};
use crate::generate::execution::{Tools, observe, seed};
use crate::generate::generated;
use crate::manifest::{Document, Exclusion, Kind, Member};
use crate::run::{Lane, Outcome, OutcomeKind};

const JOURNAL: &str = "journal/generated.json";

#[derive(Serialize)]
struct PopulationDocument<'a> {
    capability: &'a Capability,
    cases: Vec<Member>,
    kind: &'static str,
    version: u64,
}

fn rejected(failure: Failure) -> Outcome {
    Outcome {
        exit_status: -1,
        kind: OutcomeKind::Crash,
        lane: Lane::ReferenceCode,
        panic: None,
        stdout: failure.message,
    }
}

/// Observes every generated case with the pinned compiler alone and excludes
/// the cases that the reference refuses.
fn journal(tools: &Tools, document: &mut Document) -> Result<BTreeMap<String, Outcome>, Failure> {
    let build = tools.build(Lane::ReferenceCode, None);
    let mut journal = BTreeMap::new();
    for case in document
        .cases
        .iter_mut()
        .filter(|case| case.kind == Kind::Generated)
    {
        let observed = observe(&build, seed(case)?).unwrap_or_else(rejected);
        if observed.kind != OutcomeKind::Ok {
            case.exclusion.get_or_insert(Exclusion::ReferenceFails);
        }
        journal.insert(case.id.clone(), observed);
    }
    Ok(journal)
}

fn save(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let parent = path.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(parent)
        .and_then(|()| std::fs::write(path, bytes))
        .map_err(|error| Failure::at(path, error))
}

/// Writes one population file per `generate.*` capability that a case of
/// `document` names.
fn populations(directory: &Path, document: &Document) -> Result<(), Failure> {
    let named: BTreeSet<Capability> = document
        .cases
        .iter()
        .flat_map(|case| &case.capabilities)
        .filter(|capability| capability.owner() == Owner::Generate)
        .cloned()
        .collect();
    for capability in named {
        let name = String::from(capability.clone());
        let cases = document
            .cases
            .iter()
            .filter(|case| case.capabilities.contains(&capability))
            .map(|case| Member {
                id: case.id.clone(),
                exclusion: case.exclusion,
            })
            .collect();
        let file = PopulationDocument {
            capability: &capability,
            cases,
            kind: "population",
            version: generated::VERSION,
        };
        let path: PathBuf = directory.join("population").join(format!("{name}.json"));
        let bytes = canonical::to_vec(&file).map_err(|error| Failure::at(&path, error))?;
        save(&path, &bytes)?;
    }
    Ok(())
}

/// Canonicalizes `manifest`, reads it, and parses it as a document.
/// Returns the canonical path, its parent directory, and the document.
fn load_document(manifest: &Path) -> Result<(PathBuf, PathBuf, Document), Failure> {
    let path = manifest
        .canonicalize()
        .map_err(|error| Failure::at(manifest, error))?;
    let directory = path.parent().unwrap_or(Path::new("/")).to_path_buf();
    let document: Document =
        canonical::from_slice(&read(&path)?).map_err(|error| Failure::at(&path, error))?;
    Ok((path, directory, document))
}

/// Writes the generated programs into `directory` and merges them into
/// `document`, replacing any listed case with the same id.
fn merge_generated_cases(document: &mut Document, directory: &Path) -> Result<(), Failure> {
    for case in (generated::write_programs(directory)?).into_iter().rev() {
        document.cases.retain(|listed| listed.id != case.id);
        document.cases.insert(0, case);
    }
    Ok(())
}

/// Runs the reference journal over `document`, writes its canonical bytes
/// under `directory`, and returns those bytes so the caller can record the
/// journal digest.
fn write_journal(
    tools: &Tools,
    document: &mut Document,
    directory: &Path,
) -> Result<Vec<u8>, Failure> {
    let journal_path = directory.join(JOURNAL);
    let bytes = canonical::to_vec(&journal(tools, document)?)
        .map_err(|error| Failure::at(&journal_path, error))?;
    save(&journal_path, &bytes)?;
    Ok(bytes)
}

/// `gate corpus reference <manifest> generated`: writes the programs and
/// their manifest entries, runs the pinned compiler over each and records
/// the journal digest and the exclusions in the manifest.
pub(crate) fn reference(manifest: &Path) -> Result<(), Failure> {
    let (path, directory, mut document) = load_document(manifest)?;
    let tools = Tools::detect()?;
    merge_generated_cases(&mut document, &directory)?;
    let bytes = write_journal(&tools, &mut document, &directory)?;
    document
        .journals
        .insert("generated".to_owned(), Digest::of(&bytes));
    populations(&directory, &document)?;
    let bytes = canonical::to_vec(&document).map_err(|error| Failure::at(&path, error))?;
    save(&path, &bytes)
}
