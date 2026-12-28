//! Forced case pairs and shared results for one permitted set.

use std::path::Path;

use super::cache::{Inputs, Shared};
use super::{Candidate, Tools, executed};
use crate::failure::Failure;
use crate::generate::process::bounded;
use crate::manifest::Case;
use crate::run::Pair;

/// Observes both lanes of `case`, or reuses the qualifying execution that
/// `results` holds for its object (Promotion and revocation rule 13).
fn pair(
    tools: &Tools,
    case: &Case,
    candidate: &Candidate<'_>,
    inputs: Option<&Inputs<'_>>,
) -> Result<Pair, Failure> {
    let line = candidate.line()?;
    let shared = Shared::of(case, candidate, inputs)?;
    if let Some(cached) = shared.as_ref().map(Shared::load).transpose()?.flatten() {
        return Ok(cached);
    }
    let (reference, product) = executed(tools, case, candidate.corpus, line)?;
    if let Some(shared) = shared {
        shared.store(&reference, &product)?;
    }
    Ok(Pair {
        id: case.id.clone(),
        reference,
        candidate: product,
    })
}

/// Observes every crate and generated case of `cases` in id order with at most
/// `nproc` case children. A difference never stops the other cases.
pub(crate) fn pairs(
    tools: &Tools,
    cases: &[&Case],
    candidate: &Candidate<'_>,
    results: Option<&Path>,
) -> Result<Vec<Pair>, Failure> {
    if let Some(directory) = results {
        std::fs::create_dir_all(directory).map_err(|error| Failure::at(directory, error))?;
    }
    let inputs = Inputs::new(tools, candidate, results)?;
    let mut seen = bounded(cases.to_vec(), |case| {
        pair(tools, case, candidate, inputs.as_ref())
    })?;
    seen.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    Ok(seen)
}
