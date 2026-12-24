//! `gate corpus detect`: the capabilities that each crate case needs, found by
//! the replay of its recorded compile invocations through the forced compiler
//! role in the reference lane (D20, D51).

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::Output;

use receipt::canonical;
use receipt::capability::{Capability, capability_for_generate_construct};
use serde::{Deserialize, Serialize};

use super::replay::{Forced, detect_units, recorded};
use crate::failure::Failure;
use crate::manifest::{Case, Document, Kind};
use crate::pin;

/// The candidate record of one detection replay (D51).
#[derive(Serialize)]
struct CandidateLine<'a> {
    capabilities: &'a BTreeSet<Capability>,
    capability: &'a Capability,
    front: &'static str,
    lane: &'static str,
}

#[derive(Deserialize)]
struct Miss {
    capability: Capability,
}

#[derive(Deserialize)]
struct MissLine {
    miss: Miss,
}

/// The capability of the miss line on the standard error of a role.
pub(super) fn missed(output: &Output) -> Option<Capability> {
    String::from_utf8_lossy(&output.stderr)
        .lines()
        .find_map(|line| sonic_rs::from_str::<MissLine>(line).ok())
        .map(|line| line.miss.capability)
}

/// Fails with a finding for each capability by which an included crate case of
/// `manifest` differs from the detected set.
pub(crate) fn verify_capabilities(manifest: &Path) -> Result<(), Failure> {
    let (_, _, differences) = redetected(manifest)?;
    if differences.is_empty() {
        return Ok(());
    }
    Err(Failure::finding(differences.join("\n")))
}

/// Replaces the capabilities of each included crate case of `manifest` with the
/// detected ones.
pub(crate) fn update_capabilities(manifest: &Path) -> Result<(), Failure> {
    let (path, document, _) = redetected(manifest)?;
    replace(&path, &document)
}

/// The path of `manifest`, its document with the detected capabilities of each
/// included crate case, and the differences from the listed ones.
fn redetected(manifest: &Path) -> Result<(PathBuf, Document, Vec<String>), Failure> {
    let mut document = super::document(manifest)?;
    let manifest = manifest
        .canonicalize()
        .map_err(|error| Failure::at(manifest, error))?;
    let directory = manifest.parent().unwrap_or(Path::new("/"));
    let pin = pin::toolchain()?;
    let role = role()?;
    let forced = Forced {
        pin: &pin,
        role: &role,
        corpus: directory,
        line: &[],
    };
    let mut changes = Vec::new();
    let included = document
        .cases
        .iter_mut()
        .filter(|case| case.kind == Kind::Crate && case.exclusion.is_none());
    for case in included {
        let found = needed(&forced, directory, case)?;
        changes.extend(differences(case, &found));
        case.capabilities = found.into_iter().collect();
    }
    Ok((manifest, document, changes))
}

/// The compiler role executable beside `gate`.
fn role() -> Result<PathBuf, Failure> {
    let role = std::env::current_exe()
        .map_err(|error| Failure::tool(format!("own executable: {error}")))?
        .with_file_name("crab");
    if !role.is_file() {
        return Err(Failure::at(&role, "the compiler role executable is absent"));
    }
    Ok(role)
}

/// The set under which every recorded invocation of `case` ends with success.
/// It starts empty, and each replay adds the capability that it misses.
fn needed(
    forced: &Forced<'_>,
    directory: &Path,
    case: &Case,
) -> Result<BTreeSet<Capability>, Failure> {
    let named = |failure: Failure| Failure::tool(format!("case {}: {}", case.id, failure.message));
    let Some(lock) = &case.lock else {
        return Err(named(Failure::tool("no lockfile")));
    };
    let unpacked =
        recorded(forced, &directory.join(&case.path), &directory.join(lock)).map_err(named)?;
    let unknown = capability_for_generate_construct("unknown");
    let mut permitted = BTreeSet::new();
    loop {
        let line = candidate_line(&unknown, &permitted)?;
        let root = unpacked.replay_root(&format!("detect-{}", permitted.len()));
        let miss = detect_units(forced, unpacked.invocations(), &root, &line).map_err(named)?;
        let Some(capability) = miss else {
            return Ok(permitted);
        };
        if capability == unknown {
            let name = String::from(capability);
            return Err(Failure::finding(format!("case {}: {name}", case.id)));
        }
        if !permitted.insert(capability) {
            return Err(named(Failure::tool("a permitted capability is missed")));
        }
    }
}

/// The canonical line of the candidate descriptor that withholds `tested`.
fn candidate_line(
    tested: &Capability,
    permitted: &BTreeSet<Capability>,
) -> Result<Vec<u8>, Failure> {
    canonical::to_line(&CandidateLine {
        capabilities: permitted,
        capability: tested,
        front: "ReferenceFront",
        lane: "ReferenceCode",
    })
    .map_err(|error| Failure::tool(error.to_string()))
}

/// One line for each capability that only one of `case` and `found` holds.
fn differences(case: &Case, found: &BTreeSet<Capability>) -> Vec<String> {
    let listed: BTreeSet<Capability> = case.capabilities.iter().cloned().collect();
    let unlisted = found
        .difference(&listed)
        .map(|capability| (capability, "is detected and not listed"));
    let undetected = listed
        .difference(found)
        .map(|capability| (capability, "is listed and not detected"));
    unlisted
        .chain(undetected)
        .map(|(capability, state)| {
            let name = String::from(capability.clone());
            format!("case {}: capability {name} {state}", case.id)
        })
        .collect()
}

/// Replaces `manifest` by the canonical bytes of `document` through a rename.
fn replace(manifest: &Path, document: &Document) -> Result<(), Failure> {
    let staged = manifest.with_extension(format!("json.tmp-{}", std::process::id()));
    super::save(&staged, document)?;
    std::fs::rename(&staged, manifest).map_err(|error| Failure::at(manifest, error))
}
