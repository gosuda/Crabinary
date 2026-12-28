//! The reference-only run of the generated set, before any candidate run
//! (S1 task 17, D38, D39).

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::capability::{Capability, Owner};
use receipt::digest::Digest;
use serde::Serialize;

use crate::failure::{Failure, read};
use crate::generate::execution::{Build, observe, seed};
use crate::generate::generated;
use crate::generate::process::bounded;
use crate::generate::spool::Spool;
use crate::manifest::{Case, Document, Exclusion, Kind, Member};
use crate::pin;
use crate::run::{Lane, Outcome, OutcomeKind};

#[cfg(test)]
mod tests;

const JOURNAL: &str = "journal/generated.json";
/// The population files of these capabilities are written by S3 task 26.
const LATER: [&str; 4] = [
    "debug-vars",
    "debug-vars-optimized",
    "inline-asm",
    "global-asm",
];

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

/// Observes the reference lane of one generated case. A tool error stops the
/// run, and so does a process that outlives the limit: neither is a verdict
/// of the reference. A program without a `panic-location` record is one the
/// reference fails.
fn observed(build: &Build, case: &Case) -> Result<Outcome, Failure> {
    match observe(build, seed(case)?) {
        Ok(outcome) if outcome.kind == OutcomeKind::Timeout => Err(Failure::tool(format!(
            "case {}: a process of the reference outlived the limit",
            case.id
        ))),
        Ok(outcome) => Ok(outcome),
        Err(failure) if failure.code == 1 => Ok(rejected(failure)),
        Err(failure) => Err(failure),
    }
}

/// The reference outcome of `case`: the one the last unfinished run kept, or
/// a new observation that is kept for a run that is stopped after this one.
fn one(build: &Build, spool: &Spool, case: &Case) -> Result<Outcome, Failure> {
    if let Some(outcome) = spool.kept(case) {
        return Ok(outcome);
    }
    let outcome = observed(build, case)?;
    spool.keep(case, &outcome)?;
    Ok(outcome)
}

/// Observes every generated case with the pinned compiler alone, at most
/// `nproc` at a time. Each case keeps its own id, and the journal holds the
/// outcomes in the byte order of the id.
fn journal(
    build: &Build,
    spool: &Spool,
    document: &Document,
) -> Result<BTreeMap<String, Outcome>, Failure> {
    let cases: Vec<&Case> = document
        .cases
        .iter()
        .filter(|case| case.kind == Kind::Generated)
        .collect();
    let entries = bounded(cases, |case| {
        Ok((case.id.clone(), one(build, spool, case)?))
    })?;
    spool.clear()?;
    Ok(entries.into_iter().collect())
}

/// Excludes each generated case whose reference outcome is not `ok`.
fn exclude(document: &mut Document, journal: &BTreeMap<String, Outcome>) {
    for case in &mut document.cases {
        let failed = journal
            .get(&case.id)
            .is_some_and(|outcome| outcome.kind != OutcomeKind::Ok);
        if failed {
            case.exclusion.get_or_insert(Exclusion::ReferenceFails);
        }
    }
}

/// Writes `bytes` to `path` through a temporary sibling and one rename.
fn save(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let temporary = path.with_extension(format!("tmp-{}", platform::process::current_process_id()));
    let written = std::fs::create_dir_all(path.parent().unwrap_or(Path::new("/")))
        .and_then(|()| std::fs::write(&temporary, bytes))
        .and_then(|()| std::fs::rename(&temporary, path));
    if let Err(error) = written {
        let _ = std::fs::remove_file(&temporary);
        return Err(Failure::at(path, error));
    }
    Ok(())
}

/// The `generate.*` capabilities of `document` that get a population file
/// here: each that a case names, except the four whose files S3 task 26 owns.
fn named(document: &Document) -> BTreeSet<Capability> {
    document
        .cases
        .iter()
        .flat_map(|case| &case.capabilities)
        .filter(|capability| capability.owner() == Owner::Generate)
        .filter(|capability| !LATER.contains(&capability.name()))
        .cloned()
        .collect()
}

/// Writes one population file per capability of `named`, with its cases in
/// the byte order of their id and each exclusion of the reference-only run.
fn populations(directory: &Path, document: &Document) -> Result<(), Failure> {
    for capability in named(document) {
        let cases = document
            .cases
            .iter()
            .filter(|case| case.capabilities.contains(&capability))
            .map(|case| (case.id.clone(), case.exclusion))
            .collect::<BTreeMap<_, _>>()
            .into_iter()
            .map(|(id, exclusion)| Member { id, exclusion })
            .collect();
        let file = PopulationDocument {
            capability: &capability,
            cases,
            kind: "population",
            version: generated::VERSION,
        };
        let name = String::from(capability.clone());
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

/// The root the one command of task 17 runs from. The manifest lies in
/// `crates/gate/corpus` below it, so the command names its source path.
fn root(directory: &Path) -> PathBuf {
    directory
        .ancestors()
        .nth(3)
        .unwrap_or(Path::new("/"))
        .to_path_buf()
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

/// Observes the generated cases of `document`, writes their journal and
/// returns its canonical bytes so the caller can record the journal digest.
fn record(
    build: &Build,
    spool: &Spool,
    document: &mut Document,
    directory: &Path,
) -> Result<Vec<u8>, Failure> {
    let journal = journal(build, spool, document)?;
    exclude(document, &journal);
    let path = directory.join(JOURNAL);
    let bytes = canonical::to_vec(&journal).map_err(|error| Failure::at(&path, error))?;
    save(&path, &bytes)?;
    Ok(bytes)
}

/// `gate corpus reference <manifest> generated`: writes the programs and
/// their manifest entries, runs the pinned compiler over each and records
/// the journal digest and the exclusions in the manifest.
pub(crate) fn reference(manifest: &Path) -> Result<(), Failure> {
    let (path, directory, mut document) = load_document(manifest)?;
    let root = root(&directory);
    let spool = Spool::new(&root, pin::current()?.digest());
    let build = Build {
        compiler: platform::artifact::toolchain_executable(&pin::toolchain()?, "rustc"),
        lane: Lane::ReferenceCode,
        candidate: None,
        root,
    };
    merge_generated_cases(&mut document, &directory)?;
    let bytes = record(&build, &spool, &mut document, &directory)?;
    document
        .journals
        .insert("generated".to_owned(), Digest::of(&bytes));
    populations(&directory, &document)?;
    let bytes = canonical::to_vec(&document).map_err(|error| Failure::at(&path, error))?;
    save(&path, &bytes)
}
