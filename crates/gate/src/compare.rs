//! The comparator and the gate typestate that yields a `GatePass`.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use receipt::capability::{Capability, Owner};
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding, GrantTable};
use receipt::keys::Pin;

use crate::failure::Failure;
use crate::manifest::Kind;
use crate::run::{Lane, Outcome, OutcomeKind, Pair};

#[cfg(test)]
mod tests;

const MINIMUM_GENERATED: usize = 20;
/// A fixture capability has no stage crate, so its binding uses these values.
/// A fixture pass never reaches the shipped table or an epoch.
const FIXTURE_STAGE_VERSION: &str = "0.0.0";
const FIXTURE_EPOCH: u64 = 1;

pub(crate) fn adapter_digest() -> Result<String, Failure> {
    let adapter = std::env::var_os("CRABINARY_ADAPTER_PATH")
        .filter(|value| !value.is_empty())
        .ok_or_else(|| Failure::tool("CRABINARY_ADAPTER_PATH is not set".to_owned()))?;
    let mut sidecar = PathBuf::from(adapter).into_os_string();
    sidecar.push(".sha256");
    let sidecar = PathBuf::from(sidecar);
    let contents = std::fs::read_to_string(&sidecar).map_err(|error| {
        Failure::tool(format!(
            "cannot read adapter digest {}: {error}",
            sidecar.display()
        ))
    })?;
    let token = contents.split_whitespace().next().ok_or_else(|| {
        Failure::tool(format!("malformed adapter digest in {}", sidecar.display()))
    })?;
    let valid = token.len() == 64
        && token
            .bytes()
            .all(|byte| byte.is_ascii_digit() || (b'a'..=b'f').contains(&byte));
    if !valid {
        return Err(Failure::tool(format!(
            "malformed adapter digest in {}: expected 64 lowercase hex characters",
            sidecar.display()
        )));
    }
    Ok(token.to_owned())
}

/// Writes `target/gate/packaging.txt`, the line that `doctor` must print for
/// `table` after the rebuild.
pub(crate) fn write_packaging(root: &Path, adapter: &str, table: &[u8]) -> Result<(), Failure> {
    let directory = root.join("target").join("gate");
    std::fs::create_dir_all(&directory).map_err(|error| Failure::at(&directory, error))?;
    let path = directory.join("packaging.txt");
    let grants = Digest::of(table).to_hex();
    let line = format!("embedded adapter {adapter} grants {grants}");
    std::fs::write(&path, format!("{line}\n")).map_err(|error| Failure::at(&path, error))
}

fn kind_class(kind: OutcomeKind) -> Option<&'static str> {
    match kind {
        OutcomeKind::Ok => None,
        OutcomeKind::Skip => Some("kind-skip"),
        OutcomeKind::Crash => Some("kind-crash"),
        OutcomeKind::Timeout => Some("kind-timeout"),
        OutcomeKind::Fallback => Some("kind-fallback"),
        OutcomeKind::Removed => Some("kind-removed"),
    }
}

fn value_difference<T: PartialEq + std::fmt::Debug>(
    id: &str,
    class: &str,
    reference: &T,
    candidate: &T,
) -> Option<String> {
    (reference != candidate)
        .then(|| format!("difference {id} {class} reference {reference:?} candidate {candidate:?}"))
}

fn lane_difference(id: &str, side: &str, requested: Lane, outcome: &Outcome) -> Option<String> {
    let observed = outcome.lane;
    (observed != requested).then(|| {
        format!(
            "difference {id} lane {side} unit {id} requested {requested:?} observed {observed:?}"
        )
    })
}

fn pair_differences(pair: &Pair) -> impl Iterator<Item = String> {
    let Pair {
        id,
        reference,
        candidate,
    } = pair;
    let first = kind_class(reference.kind);
    let second = kind_class(candidate.kind).filter(|class| first != Some(*class));
    let kinds = [first, second].map(|class| {
        class.map(|class| {
            format!(
                "difference {id} {class} reference {:?} candidate {:?}",
                reference.kind, candidate.kind
            )
        })
    });
    let values = [
        value_difference(
            id,
            "exit-status",
            &reference.exit_status,
            &candidate.exit_status,
        ),
        value_difference(id, "stdout", &reference.stdout, &candidate.stdout),
        value_difference(id, "panic", &reference.panic, &candidate.panic),
        lane_difference(id, "reference", Lane::ReferenceCode, reference),
        lane_difference(id, "candidate", Lane::ProductCode, candidate),
    ];
    values.into_iter().chain(kinds).flatten()
}

/// Every difference of every pair, in the order of the pairs.
pub(crate) fn differences(pairs: &[Pair]) -> Vec<String> {
    pairs.iter().flat_map(pair_differences).collect()
}

/// Whether the qualifying population is too small for a `GatePass`.
pub(crate) fn below_minimum(capability: &Capability, qualifying: &[(String, Kind)]) -> bool {
    if capability.owner() != Owner::Generate {
        return qualifying.is_empty();
    }
    let count = |wanted| {
        qualifying
            .iter()
            .filter(|(_, kind)| *kind == wanted)
            .count()
    };
    count(Kind::Crate) < 1 || count(Kind::Generated) < MINIMUM_GENERATED
}

/// The corpus that a gate run measures.
#[derive(Debug)]
pub(crate) struct Corpus {
    pub(crate) manifest: Digest,
    pub(crate) population: Digest,
    /// The id and kind of each qualifying case.
    pub(crate) qualifying: Vec<(String, Kind)>,
}

pub(crate) struct Running;

#[derive(Debug)]
pub(crate) struct Failed {
    pub(crate) reason: String,
}

#[derive(Debug)]
pub(crate) struct Gate<S> {
    capability: Capability,
    binding: Binding,
    remaining: BTreeSet<String>,
    below_minimum: bool,
    pub(crate) state: S,
}

/// The proof of one complete gate run. `Gate::close` is its one constructor.
#[derive(Debug)]
pub(crate) struct GatePass {
    capability: Capability,
    binding: Binding,
}

impl GatePass {
    pub(crate) fn binding(&self) -> &Binding {
        &self.binding
    }

    /// The bytes of a table that holds the row of this pass alone.
    pub(crate) fn table(&self) -> Result<Vec<u8>, Failure> {
        let row = (self.capability.clone(), self.binding.clone());
        GrantTable::new([row])
            .to_vec()
            .map_err(|error| Failure::tool(error.to_string()))
    }
}

impl<S> Gate<S> {
    fn with<T>(self, state: T) -> Gate<T> {
        Gate {
            capability: self.capability,
            binding: self.binding,
            remaining: self.remaining,
            below_minimum: self.below_minimum,
            state,
        }
    }
}

impl Gate<Running> {
    /// Opens the gate that can earn `binding`.
    pub(crate) fn open(capability: Capability, binding: Binding, corpus: &Corpus) -> Gate<Running> {
        Gate {
            below_minimum: below_minimum(&capability, &corpus.qualifying),
            remaining: corpus.qualifying.iter().map(|(id, _)| id.clone()).collect(),
            capability,
            binding,
            state: Running,
        }
    }

    pub(crate) fn agree(&mut self, case: &str) {
        self.remaining.remove(case);
    }

    pub(crate) fn differ(self, differences: &[String]) -> Gate<Failed> {
        let reason = differences.join("\n");
        self.with(Failed { reason })
    }

    pub(crate) fn close(self) -> Result<GatePass, Box<Gate<Failed>>> {
        let reason = if self.below_minimum {
            format!(
                "population below minimum: {}",
                String::from(self.capability.clone())
            )
        } else if let Some(case) = self.remaining.first() {
            format!("case {case} has no agreement")
        } else {
            return Ok(GatePass {
                capability: self.capability,
                binding: self.binding,
            });
        };
        Err(Box::new(self.with(Failed { reason })))
    }
}

/// The binding of a fixture pass, which reaches only the scratch table.
pub(crate) fn fixture_binding(pin: Pin, corpus: &Corpus) -> Binding {
    Binding::new(
        pin,
        BOOTSTRAP_TARGET.to_owned(),
        corpus.manifest,
        corpus.population,
        FIXTURE_STAGE_VERSION.to_owned(),
        FIXTURE_EPOCH,
    )
}

/// The one gate run over `pairs`: a pass only for agreement on the whole
/// qualifying population.
pub(crate) fn pass(
    capability: &Capability,
    binding: Binding,
    corpus: &Corpus,
    pairs: &[Pair],
) -> Result<GatePass, Failure> {
    let mut gate = Gate::open(capability.clone(), binding, corpus);
    let differences = differences(pairs);
    let closed = if differences.is_empty() {
        for pair in pairs {
            gate.agree(&pair.id);
        }
        gate.close()
    } else {
        Err(Box::new(gate.differ(&differences)))
    };
    closed.map_err(|failed| Failure::finding(failed.state.reason))
}
