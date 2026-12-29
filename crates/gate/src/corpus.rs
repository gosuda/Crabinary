//! `gate corpus reference`: the run of the pinned tools over the frozen crate
//! corpus, before any candidate run (D39).

mod artifacts;
mod detect;
mod order;
mod output;
mod package;
mod record;
mod recording;
mod replay;
mod reset;
mod run;
pub(crate) use detect::{update_capabilities, verify_capabilities};
#[cfg(test)]
pub(crate) use record::write_script;
pub(crate) use recording::compile_text;
pub(crate) use replay::{Forced, crate_pair};
#[cfg(test)]
mod tests;

use std::collections::BTreeMap;
use std::path::Path;

use receipt::canonical;
use receipt::digest::Digest;
use serde::Serialize;

use crate::failure::{Failure, read};
use crate::manifest::{Document, Exclusion, Kind, Manifest};
use crate::pin;
use run::{CaseRun, Tools};

#[derive(Debug, Default, Serialize)]
struct Journal {
    cases: BTreeMap<String, CaseRun>,
}

/// Runs the reference over the set `set` of `manifest`, writes its journal and
/// records the journal digest and the failed cases in the manifest.
pub(crate) fn reference(manifest: &Path, set: &str) -> Result<(), Failure> {
    match set {
        "crates" => {}
        "generated" => return crate::generate::reference::reference(manifest),
        _ => return Err(Failure::tool(format!("set {set} has no reference run"))),
    }
    let mut document = document(manifest)?;
    let manifest = manifest
        .canonicalize()
        .map_err(|error| Failure::at(manifest, error))?;
    let directory = manifest.parent().unwrap_or(Path::new("/"));
    let journal = run_cases(&document, directory)?;
    let bytes = save(&directory.join("journal").join("crates.json"), &journal)?;
    record(&mut document, &journal, Digest::of(&bytes));
    save(&manifest, &document).map(drop)
}

fn document(manifest: &Path) -> Result<Document, Failure> {
    Manifest::load(manifest)?;
    let document: Document =
        sonic_rs::from_slice(&read(manifest)?).map_err(|error| Failure::at(manifest, error))?;
    Ok(document)
}

fn save(path: &Path, value: &impl Serialize) -> Result<Vec<u8>, Failure> {
    let bytes = canonical::to_vec(value).map_err(|error| Failure::at(path, error))?;
    write(path, &bytes)?;
    Ok(bytes)
}

/// Runs every crate case that has a lockfile, excluded or not, so that two runs
/// write equal journals.
fn run_cases(document: &Document, directory: &Path) -> Result<Journal, Failure> {
    let tools = Tools::new(pin::toolchain()?, directory)?;
    let mut journal = Journal::default();
    let locked = document
        .cases
        .iter()
        .filter(|case| case.kind == Kind::Crate);
    for case in locked {
        if let Some(lock) = &case.lock {
            let result = tools.run(&directory.join(&case.path), &directory.join(lock))?;
            journal.cases.insert(case.id.clone(), result);
        }
    }
    Ok(journal)
}

fn record(document: &mut Document, journal: &Journal, digest: Digest) {
    for case in &mut document.cases {
        if journal.cases.get(&case.id).is_some_and(CaseRun::failed) {
            case.exclusion.get_or_insert(Exclusion::ReferenceFails);
        }
    }
    document.journals.insert("crates".to_owned(), digest);
}

fn write(path: &Path, bytes: &[u8]) -> Result<(), Failure> {
    let parent = path.parent().unwrap_or(Path::new("/"));
    std::fs::create_dir_all(parent)
        .and_then(|()| std::fs::write(path, bytes))
        .map_err(|error| Failure::at(path, error))
}
