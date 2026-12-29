//! What `gate run` checks and selects before a comparison.

use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::capability::{Capability, Owner};
use receipt::grant::{BOOTSTRAP_TARGET, Binding};
use receipt::keys::Pin;
use serde::{Deserialize, Serialize};

use crate::compare::{Corpus, GatePass, below_minimum, differences, fixture_binding, pass};
use crate::failure::Failure;
use crate::generate::execution;
use crate::manifest::{Case, Kind, Listed, Manifest, Population, listed};
use crate::{promote, reconcile};

mod fixture;
#[cfg(test)]
mod tests;

const SLICE: usize = 24;
const SHIPPED: &str = "crates/gate/corpus/manifest.json";
/// The scratch table of a `GatePass` outside the shipped corpus, beside its
/// manifest.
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
    pub(crate) corpus: Corpus,
    /// The directory of the manifest.
    directory: PathBuf,
    /// Whether the manifest is the shipped corpus of the tree.
    shipped: bool,
    /// A live i128 run also needs the cross-lane comparison before it can pass.
    check_mixed_abi: bool,
}

impl Prepared {
    fn check_matrix(&self) -> Result<(), Failure> {
        if !self.check_mixed_abi {
            return Ok(());
        }
        execution::mixed_abi(&execution::Tools::detect()?).map_err(|mut failure| {
            let mut found = differences(&self.pairs);
            found.push(failure.message);
            failure.message = found.join("\n");
            failure
        })
    }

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

/// Drain all capability sets. A tool error takes precedence over a difference.
fn reduce_groups(
    name: &str,
    groups: impl IntoIterator<Item = Result<Vec<Pair>, Failure>>,
) -> Result<Vec<Pair>, Failure> {
    let mut pairs = Vec::new();
    let mut retained: Option<Failure> = None;
    for group in groups {
        match group {
            Ok(mut found) => pairs.append(&mut found),
            Err(error)
                if retained
                    .as_ref()
                    .is_none_or(|first| error.code > first.code) =>
            {
                retained = Some(error);
            }
            Err(_) => {}
        }
    }
    pairs.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    let Some(mut failure) = retained else {
        return Ok(pairs);
    };
    let mut messages = vec![format!("{name}: {}", failure.message)];
    messages.extend(differences(&pairs));
    failure.message = messages.join("\n");
    Err(failure)
}

/// The outcomes of the crate and generated cases of a shipped corpus, observed in both
/// lanes of a forced run through the compiler role (S1 task 17). The permitted
/// set of each case is the set of capabilities that it declares (D20).
fn live_pairs(
    request: &Request<'_>,
    corpus: &Path,
    selected: &[&Case],
) -> Result<Vec<Pair>, Failure> {
    if selected.is_empty() {
        return Ok(Vec::new());
    }
    let name = String::from(request.capability.clone());
    let tools = execution::Tools::detect()?;
    let mut groups: BTreeMap<Vec<Capability>, Vec<&Case>> = BTreeMap::new();
    for case in selected {
        let permitted = execution::permitted_for_case(case, &request.capability, false);
        groups.entry(permitted).or_default().push(*case);
    }
    reduce_groups(
        &name,
        groups.iter().map(|(permitted, cases)| {
            let candidate = execution::Candidate {
                tested: &request.capability,
                permitted,
                corpus,
            };
            execution::pairs(&tools, cases, &candidate, request.results.as_deref())
        }),
    )
}

fn outcomes(
    request: &Request<'_>,
    manifest: &Manifest,
    selected: &[&Case],
) -> Result<Vec<Pair>, Failure> {
    match (&manifest.outcomes, request.capability.owner()) {
        (Some(_), _) => fixture_pairs(manifest, selected),
        (None, Owner::Generate) => live_pairs(request, manifest.directory(), selected),
        (None, _) => Err(Failure::tool(
            "no outcome source: the manifest has no outcomes",
        )),
    }
}

fn population(request: &Request<'_>, manifest: &Manifest) -> Result<Population, Failure> {
    let name = String::from(request.capability.clone());
    let file = format!("population/{name}.json");
    let population = Population::load(&manifest.directory().join(file))?;
    population.reconcile(manifest)?;
    Ok(population)
}

fn needs_mixed_abi(request: &Request<'_>, manifest: &Manifest, selected: &[&Case]) -> bool {
    manifest.outcomes.is_none()
        && !selected.is_empty()
        && request.capability.owner() == Owner::Generate
        && request.capability.name() == "abi-i128"
}

pub(crate) fn prepare(request: &Request<'_>) -> Result<Prepared, Failure> {
    let manifest = Manifest::load(&request.manifest)?;
    let shipped = fixture::classify(request, &manifest)?;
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
        check_mixed_abi: needs_mixed_abi(request, &manifest, &selected),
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
        shipped,
    })
}

/// The binding of the row in the private copy of the committed table (D40).
/// Only a capability with such a row is qualified in verification.
fn committed_binding(request: &Request<'_>, target: &str) -> Result<Binding, Failure> {
    let path = reconcile::private_table(request.root)?;
    reconcile::load_table(&path)?
        .binding(&request.capability, target)
        .cloned()
        .ok_or_else(|| {
            let name = String::from(request.capability.clone());
            Failure::tool(format!("{name} has no committed row to verify"))
        })
}

fn fixture_pass(request: &Request<'_>, prepared: &Prepared, pin: Pin) -> Result<GatePass, Failure> {
    let binding = fixture_binding(pin, &prepared.corpus);
    pass(
        &request.capability,
        binding,
        &prepared.corpus,
        &prepared.pairs,
    )
}

/// Compares the prepared outcomes and applies the result of the mode.
/// `pin` is only read when a `GatePass` can follow.
pub(crate) fn judge(
    request: &Request<'_>,
    prepared: &Prepared,
    pin: impl FnOnce() -> Result<Pin, Failure>,
) -> Result<(), Failure> {
    prepared.check_matrix()?;
    match (request.mode, prepared.shipped) {
        (Mode::NoPromote, _) => no_difference(prepared),
        (Mode::Promote, false) => fixture::write_scratch_table(request, prepared, pin()?),
        (Mode::VerifyAuthority, false) => verify_authority(request, prepared, pin()?),
        (mode, true) => promote::shipped(request, prepared, pin()?, mode == Mode::VerifyAuthority),
    }
}

fn no_difference(prepared: &Prepared) -> Result<(), Failure> {
    let found = differences(&prepared.pairs);
    if found.is_empty() {
        return Ok(());
    }
    Err(Failure::finding(found.join("\n")))
}

fn verify_authority(request: &Request<'_>, prepared: &Prepared, pin: Pin) -> Result<(), Failure> {
    let committed = committed_binding(request, BOOTSTRAP_TARGET)?;
    if *fixture_pass(request, prepared, pin)?.binding() != committed {
        return Err(Failure::finding(
            "the committed grant row differs from the gate pass",
        ));
    }
    Ok(())
}
