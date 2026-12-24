//! What `gate run` checks and selects before a comparison.

use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::capability::{Capability, Owner};
use receipt::grant::{BOOTSTRAP_TARGET, Binding};
use receipt::keys::Pin;
use serde::{Deserialize, Serialize};

use crate::compare::{Corpus, Gate, GatePass, below_minimum, differences};
use crate::failure::{Failure, read};
use crate::generate::execution;
use crate::manifest::{Case, Kind, Listed, Manifest, Population, listed};
use crate::reconcile;

#[cfg(test)]
mod tests;

const SLICE: usize = 24;
/// The scratch table of a fixture `GatePass`, beside its manifest.
const SCRATCH_TABLE: &str = "grants.json";

pub(crate) struct Request<'a> {
    /// The root of the tree.
    pub(crate) root: &'a Path,
    pub(crate) manifest: PathBuf,
    pub(crate) capability: Capability,
    pub(crate) mode: Mode,
    /// The directory of the shared candidate executions (rule 13).
    pub(crate) results: Option<PathBuf>,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    /// Compare only. Nothing is written.
    NoPromote,
    /// A pass writes the scratch table of the fixture.
    Promote,
    /// A pass must equal the row of the private authority copy.
    VerifyAuthority,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub(crate) enum OutcomeKind {
    Ok,
    Skip,
    Crash,
    Timeout,
    Fallback,
    Removed,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Lane {
    ProductCode,
    ReferenceCode,
}

/// A prerecorded outcome of an S0 fixture run.
#[derive(Clone, Debug, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct Outcome {
    pub(crate) exit_status: i32,
    pub(crate) kind: OutcomeKind,
    pub(crate) lane: Lane,
    pub(crate) panic: Option<String>,
    pub(crate) stdout: String,
}

#[derive(Debug, Serialize)]
pub(crate) struct Pair {
    pub(crate) id: String,
    pub(crate) reference: Outcome,
    pub(crate) candidate: Outcome,
}

#[derive(Debug)]
pub(crate) struct Prepared {
    /// The outcomes of the cases that run, in the byte order of their id.
    pub(crate) pairs: Vec<Pair>,
    /// The size of the qualifying population, when only a slice of it runs.
    sliced_from: Option<usize>,
    corpus: Corpus,
    /// The directory of the manifest.
    directory: PathBuf,
}

impl Prepared {
    pub(crate) fn lines(&self, capability: &Capability) -> Vec<String> {
        let name = String::from(capability.clone());
        let slice = self
            .sliced_from
            .map(|population| format!("slice {} of {population}", self.pairs.len()));
        let minimum = below_minimum(capability, &self.corpus.qualifying)
            .then(|| format!("population below minimum: {name}"));
        slice.into_iter().chain(minimum).collect()
    }
}

fn seed(case: &Case) -> Result<u64, Failure> {
    let name = case.id.rsplit('/').next().unwrap_or_default();
    let stem = name.strip_suffix(".rs").unwrap_or(name);
    stem.parse()
        .map_err(|_| Failure::tool(format!("case {}: no numeric seed", case.id)))
}

/// The first generated cases in ascending seed order (S0 task 9).
fn slice<'a>(qualifying: &[&'a Case]) -> Result<Vec<&'a Case>, Failure> {
    let mut seeded = qualifying
        .iter()
        .filter(|case| case.kind == Kind::Generated)
        .map(|case| seed(case).map(|seed| (seed, *case)))
        .collect::<Result<Vec<_>, _>>()?;
    seeded.sort_unstable_by_key(|(seed, _)| *seed);
    Ok(seeded
        .into_iter()
        .take(SLICE)
        .map(|(_, case)| case)
        .collect())
}

fn outcome(directory: &Path, entry: &Listed) -> Result<Outcome, Failure> {
    let Listed { path, digest } = entry;
    let bytes = listed(directory, path, *digest)?;
    canonical::from_slice(&bytes).map_err(|error| Failure::at(&directory.join(path), error))
}

fn fixture_pairs(manifest: &Manifest, selected: &[&Case]) -> Result<Vec<Pair>, Failure> {
    let outcomes = manifest
        .outcomes
        .as_ref()
        .ok_or_else(|| Failure::tool("no outcome source: the manifest has no outcomes"))?;
    if let Some(id) = outcomes.keys().find(|id| !manifest.cases.contains_key(*id)) {
        return Err(Failure::tool(format!("outcome for unknown case {id}")));
    }
    let load = |case: &&Case| {
        let mapping = outcomes
            .get(&case.id)
            .ok_or_else(|| Failure::tool(format!("case {}: no outcome pair", case.id)))?;
        Ok(Pair {
            id: case.id.clone(),
            reference: outcome(manifest.directory(), &mapping.reference)?,
            candidate: outcome(manifest.directory(), &mapping.candidate)?,
        })
    };
    selected.iter().map(load).collect()
}

/// The outcomes of the generated cases of a shipped corpus, observed in both
/// lanes of a forced run through the compiler role (S1 task 17).
fn live_pairs(request: &Request<'_>, selected: &[&Case]) -> Result<Vec<Pair>, Failure> {
    let mut cases = Vec::new();
    for case in selected {
        if case.kind != Kind::Generated {
            return Err(Failure::tool(format!(
                "case {}: only generated cases have a forced replay",
                case.id
            )));
        }
        cases.push(*case);
    }
    let permitted = vec![request.capability.clone()];
    let candidate = execution::Candidate {
        tested: &request.capability,
        permitted: &permitted,
    };
    let name = String::from(request.capability.clone());
    execution::pairs(
        &execution::Tools::detect()?,
        &cases,
        &candidate,
        request.results.as_deref(),
    )
    .map_err(|failure| Failure::tool(format!("{name}: {}", failure.message)))
}

fn outcomes(
    request: &Request<'_>,
    manifest: &Manifest,
    selected: &[&Case],
) -> Result<Vec<Pair>, Failure> {
    match (&manifest.outcomes, request.capability.owner()) {
        (Some(_), _) => fixture_pairs(manifest, selected),
        (None, Owner::Generate) if selected.iter().any(|case| case.kind == Kind::Generated) => {
            live_pairs(request, selected)
        }
        (None, _) => Err(Failure::tool(
            "no outcome source: the manifest has no outcomes",
        )),
    }
}

/// Whether `path` is in the shipped corpus or beside the shipped grant table.
fn is_shipped(path: &Path) -> bool {
    path.ancestors().any(|ancestor| {
        ancestor.ends_with("crates/gate/corpus") || ancestor.ends_with("crates/crabinary")
    })
}

fn resolved(path: &Path) -> Result<PathBuf, Failure> {
    path.canonicalize()
        .map_err(|error| Failure::at(path, error))
}

/// The `outcomes` mapping belongs to fixtures, never to the shipped corpus. The
/// paths decide alone, so the working directory cannot lift the refusal.
/// A link can put the manifest, its directory or the scratch table elsewhere, so each is resolved.
fn refuse_shipped_mapping(request: &Request<'_>, manifest: &Manifest) -> Result<(), Failure> {
    if manifest.outcomes.is_none() {
        return Ok(());
    }
    let directory = Path::new(".").join(manifest.directory());
    let table = directory.join(SCRATCH_TABLE);
    let mut paths = vec![resolved(&request.manifest)?, resolved(&directory)?];
    if table.is_symlink() {
        paths.push(resolved(&table)?);
    }
    if paths.iter().any(|path| is_shipped(path)) {
        return Err(Failure::tool("outcomes are refused outside a fixture run"));
    }
    Ok(())
}

fn population(request: &Request<'_>, manifest: &Manifest) -> Result<Population, Failure> {
    let name = String::from(request.capability.clone());
    let file = format!("population/{name}.json");
    let population = Population::load(&manifest.directory().join(file))?;
    population.reconcile(manifest)?;
    Ok(population)
}

pub(crate) fn prepare(request: &Request<'_>) -> Result<Prepared, Failure> {
    let manifest = Manifest::load(&request.manifest)?;
    refuse_shipped_mapping(request, &manifest)?;
    let population = population(request, &manifest)?;
    let qualifying: Vec<&Case> = population
        .cases
        .iter()
        .filter(|member| member.exclusion.is_none())
        .filter_map(|member| manifest.cases.get(&member.id))
        .collect();
    let sliced = request.mode == Mode::NoPromote && request.capability.owner() == Owner::Generate;
    let mut selected = if sliced {
        slice(&qualifying)?
    } else {
        qualifying.clone()
    };
    selected.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    Ok(Prepared {
        pairs: outcomes(request, &manifest, &selected)?,
        sliced_from: sliced.then_some(qualifying.len()),
        corpus: Corpus {
            manifest: manifest.digest,
            population: population.digest,
            qualifying: qualifying
                .iter()
                .map(|case| (case.id.clone(), case.kind))
                .collect(),
        },
        directory: manifest.directory().to_path_buf(),
    })
}

#[derive(Deserialize, Serialize)]
struct CommittedRow {
    binding: Binding,
    capability: Capability,
}

#[derive(Deserialize, Serialize)]
struct CommittedTable {
    rows: Vec<CommittedRow>,
}

/// The binding of the row in the private copy of the committed table (D40).
/// Only a capability with such a row is qualified in verification.
fn committed_binding(request: &Request<'_>, target: &str) -> Result<Binding, Failure> {
    let path = reconcile::private_table(request.root)?;
    let table: CommittedTable =
        canonical::from_slice(&read(&path)?).map_err(|error| Failure::at(&path, error))?;
    table
        .rows
        .into_iter()
        .find(|row| row.capability == request.capability && row.binding.target() == target)
        .map(|row| row.binding)
        .ok_or_else(|| {
            let name = String::from(request.capability.clone());
            Failure::tool(format!("{name} has no committed row to verify"))
        })
}

fn pass(
    request: &Request<'_>,
    prepared: &Prepared,
    pin: Pin,
    target: &str,
) -> Result<GatePass, Failure> {
    let mut gate = Gate::open(request.capability.clone(), pin, &prepared.corpus, target);
    let differences = differences(&prepared.pairs);
    let closed = if differences.is_empty() {
        for pair in &prepared.pairs {
            gate.agree(&pair.id);
        }
        gate.close()
    } else {
        Err(Box::new(gate.differ(&differences)))
    };
    closed.map_err(|failed| Failure::finding(failed.state.reason))
}

/// Compares the prepared outcomes and applies the result of the mode.
/// `pin` is only read when a `GatePass` can follow.
pub(crate) fn judge(
    request: &Request<'_>,
    prepared: &Prepared,
    pin: impl FnOnce() -> Result<Pin, Failure>,
) -> Result<(), Failure> {
    match request.mode {
        Mode::NoPromote => no_difference(prepared),
        Mode::Promote => write_scratch_table(request, prepared, pin()?),
        Mode::VerifyAuthority => verify_authority(request, prepared, pin()?),
    }
}

fn no_difference(prepared: &Prepared) -> Result<(), Failure> {
    let found = differences(&prepared.pairs);
    if found.is_empty() {
        return Ok(());
    }
    Err(Failure::finding(found.join("\n")))
}

fn write_scratch_table(
    request: &Request<'_>,
    prepared: &Prepared,
    pin: Pin,
) -> Result<(), Failure> {
    let table = pass(request, prepared, pin, BOOTSTRAP_TARGET)?.table()?;
    let path = prepared.directory.join(SCRATCH_TABLE);
    std::fs::write(&path, table).map_err(|error| Failure::at(&path, error))
}

fn verify_authority(request: &Request<'_>, prepared: &Prepared, pin: Pin) -> Result<(), Failure> {
    let committed = committed_binding(request, BOOTSTRAP_TARGET)?;
    if *pass(request, prepared, pin, BOOTSTRAP_TARGET)?.binding() != committed {
        return Err(Failure::finding(
            "the committed grant row differs from the gate pass",
        ));
    }
    Ok(())
}
