//! Forced-lane execution of the corpus cases through the compiler role, the
//! `.comment` object check and the shared result files of a gate run (S1 task
//! 17, D20, D51).

use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{Duration, Instant};

use serde::Serialize;

use receipt::canonical;
use receipt::capability::Capability;

use crate::corpus::{Forced, compile_text, crate_pair};
use crate::failure::Failure;
use crate::generate::comment::{Comment, comment};
use crate::generate::process::{Scratch, bounded, outcome, run_within};
use crate::manifest::{Case, Kind};
use crate::pin;
use crate::run::{Lane, Outcome, OutcomeKind, Pair};

use cache::Shared;

mod cache;
mod mixed;
pub(crate) use mixed::mixed_abi;
#[cfg(test)]
mod tests;

const SOURCE: &str = "crates/gate/corpus/generated/";
pub(crate) const CONTROL: [&str; 6] = [
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_REPORT_FD",
    "CRABINARY_UNIT_KEY",
    "CRABINARY_RESTART",
    "CRABINARY_REQUEST_POLICY",
];
/// Variables that only the children of a forced-lane execution lose.
const EXECUTION: [&str; 3] = ["CRABINARY_ADAPTER_COPY", "CRABINARY_ROLE", PROXY];
/// The 60 s limit of the comparison path; the detection replay uses its own 300 s limit.
const CASE_LIMIT: Duration = Duration::from_secs(60);

/// A toolchain that the environment names for a rustup proxy is not the pin,
/// so the pinned compiler starts with its own sysroot.
pub(crate) const PROXY: &str = "RUSTUP_TOOLCHAIN";

/// The pinned compiler and the compiler role executable.
pub(crate) struct Tools {
    pin: PathBuf,
    role: PathBuf,
    /// The working directory of the one command of task 17.
    root: PathBuf,
}

/// The candidate record of one forced compiler role (D51).
pub(crate) struct Candidate<'a> {
    pub(crate) tested: &'a Capability,
    pub(crate) permitted: &'a [Capability],
    /// The directory of the manifest, which holds the corpus sources.
    pub(crate) corpus: &'a Path,
}

pub(super) struct Build {
    pub(super) compiler: PathBuf,
    pub(super) lane: Lane,
    pub(super) candidate: Option<Vec<u8>>,
    pub(super) root: PathBuf,
}

impl Tools {
    /// The tools for a run whose command starts in the working directory.
    pub(crate) fn detect() -> Result<Tools, Failure> {
        Tools::in_root(Path::new("."))
    }

    /// The tools for a run whose command starts in `root`.
    pub(crate) fn in_root(root: &Path) -> Result<Tools, Failure> {
        let role = std::env::current_exe()
            .map_err(|error| Failure::tool(format!("own executable: {error}")))?
            .parent()
            .unwrap_or(Path::new("/"))
            .join("crab");
        if !role.is_file() {
            return Err(Failure::at(&role, "the compiler role executable is absent"));
        }
        Ok(Tools {
            pin: pin::toolchain()?,
            role,
            root: root.to_path_buf(),
        })
    }

    pub(super) fn build(&self, lane: Lane, candidate_line: Option<Vec<u8>>) -> Build {
        let role = candidate_line.is_some();
        Build {
            compiler: if role {
                self.role.clone()
            } else {
                self.pin.join("bin/rustc")
            },
            lane,
            candidate: candidate_line,
            root: self.root.clone(),
        }
    }
}

#[derive(Serialize)]
struct Descriptor<'a> {
    capabilities: &'a [Capability],
    capability: &'a Capability,
    front: &'a str,
    lane: &'a str,
}

/// The wire name of a generation lane.
fn lane_name(lane: Lane) -> &'static str {
    match lane {
        Lane::ProductCode => "ProductCode",
        Lane::ReferenceCode => "ReferenceCode",
    }
}

impl Candidate<'_> {
    /// The one canonical line of the candidate descriptor.
    fn line(&self) -> Result<Vec<u8>, Failure> {
        self.line_for(Lane::ProductCode)
    }

    pub(crate) fn line_for(&self, lane: Lane) -> Result<Vec<u8>, Failure> {
        if !self.permitted.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err(Failure::tool("candidate capabilities are not increasing"));
        }
        canonical::to_line(&Descriptor {
            capabilities: self.permitted,
            capability: self.tested,
            front: "ReferenceFront",
            lane: lane_name(lane),
        })
        .map_err(|error| Failure::tool(error.to_string()))
    }
}

/// Compiles the program of `seed` into `out` with the one command of task 17.
fn compile(build: &Build, seed: u64, out: &Path, limit: Duration) -> Result<Outcome, Failure> {
    let name = format!("case_{seed}");
    let mut command = Command::new(&build.compiler);
    command
        .args([
            "--crate-name",
            &name,
            "--crate-type",
            "bin",
            "--edition",
            "2024",
            "-C",
            "opt-level=0",
            "-C",
            "debuginfo=0",
            "-C",
            "panic=unwind",
            "--emit=link",
            "-o",
        ])
        .arg(out.join(&name))
        .arg(format!("{SOURCE}{seed}.rs"));
    for name in CONTROL.iter().chain(&EXECUTION) {
        command.env_remove(name);
    }
    command.current_dir(&build.root);
    if let Some(line) = &build.candidate {
        command
            .env("CRABINARY_ROLE", "compiler")
            .env("CRABINARY_FORCE_LANE", "ProductCode")
            .env("CRABINARY_CANDIDATE_FD", "0");
        let output = run_within(&mut command, Some(line), limit)?;
        return Ok(outcome(output.status, build.lane, compile_text(&output)));
    }
    let output = run_within(&mut command, None, limit)?;
    let text = if output.status.success() {
        String::from_utf8_lossy(&output.stdout).into_owned()
    } else {
        String::from_utf8_lossy(&output.stderr).into_owned()
    };
    Ok(outcome(output.status, build.lane, text))
}

/// The `panic-location` record of a program output: exactly one line with a
/// source path and two positive decimal integers.
fn panic_location(stdout: &str) -> Result<String, Failure> {
    let record = "panic-location record";
    let mut lines = stdout
        .lines()
        .filter(|line| line.starts_with("panic-location\t"));
    let Some(line) = lines.next() else {
        return Err(Failure::finding(format!("missing {record}")));
    };
    let fields: Vec<&str> = line.split('\t').collect();
    let [_, file, line_number, column] = fields.as_slice() else {
        return Err(Failure::finding(format!("malformed or duplicate {record}")));
    };
    let positive = |field: &str| field.parse::<u32>().is_ok_and(|number| number > 0);
    if lines.next().is_some() || file.is_empty() || !positive(line_number) || !positive(column) {
        return Err(Failure::finding(format!("malformed or duplicate {record}")));
    }
    Ok(line.to_owned())
}

/// Builds and runs the program of `seed` in the lane of `build`. An object
/// whose `.comment` names the reference compiler makes the outcome a fallback.
pub(super) fn observe(build: &Build, seed: u64) -> Result<Outcome, Failure> {
    let started = Instant::now();
    let lane = build.lane;
    let tag = format!("{seed}-{lane:?}");
    let scratch = Scratch::new(&tag)?;
    let mut observed = compile(
        build,
        seed,
        &scratch.0,
        CASE_LIMIT.saturating_sub(started.elapsed()),
    )?;
    if observed.kind != OutcomeKind::Ok {
        return Ok(observed);
    }
    let binary = scratch.0.join(format!("case_{seed}"));
    let mut program = Command::new(&binary);
    for name in CONTROL.iter().chain(&EXECUTION) {
        program.env_remove(name);
    }
    let output = run_within(
        &mut program,
        None,
        CASE_LIMIT.saturating_sub(started.elapsed()),
    )?;
    let stdout = String::from_utf8_lossy(&output.stdout).into_owned();
    observed = outcome(output.status, lane, stdout);
    finish_observed(observed, lane, &scratch.0)
}

/// Records the panic location of `observed` and, in the product lane, makes
/// it a fallback unless the `.comment` of `scratch` names the product.
fn finish_observed(mut observed: Outcome, lane: Lane, scratch: &Path) -> Result<Outcome, Failure> {
    observed.panic = if lane == Lane::ReferenceCode {
        Some(panic_location(&observed.stdout)?)
    } else {
        panic_location(&observed.stdout).ok()
    };
    if lane == Lane::ProductCode {
        let named = comment(scratch)?;
        if !matches!((lane, named), (Lane::ProductCode, Comment::Product)) {
            observed.kind = OutcomeKind::Fallback;
        }
    }
    Ok(observed)
}

pub(super) fn seed(case: &Case) -> Result<u64, Failure> {
    case.id
        .strip_prefix("generated/")
        .and_then(|stem| stem.strip_suffix(".rs"))
        .unwrap_or_default()
        .parse()
        .map_err(|_| Failure::tool(format!("case {}: no numeric seed", case.id)))
}

/// Observes the reference lane of `case`, rejecting a program it rejects.
fn reference_outcome(tools: &Tools, case: &Case) -> Result<Outcome, Failure> {
    match observe(&tools.build(Lane::ReferenceCode, None), seed(case)?) {
        Ok(observed) if observed.kind == OutcomeKind::Ok => Ok(observed),
        Ok(observed) => Err(Failure::tool(format!(
            "case {}: the reference rejects the program: {}",
            case.id, observed.stdout
        ))),
        Err(failure) => Err(Failure::tool(format!(
            "case {}: {}",
            case.id, failure.message
        ))),
    }
}

/// Observes the product lane of `case` under the candidate `line`.
fn product_outcome(tools: &Tools, case: &Case, line: Vec<u8>) -> Result<Outcome, Failure> {
    observe(&tools.build(Lane::ProductCode, Some(line)), seed(case)?)
}

/// Observes both lanes of a generated `case` under the candidate `line`.
fn generated_outcomes(
    tools: &Tools,
    case: &Case,
    line: Vec<u8>,
) -> Result<(Outcome, Outcome), Failure> {
    Ok((
        reference_outcome(tools, case)?,
        product_outcome(tools, case, line)?,
    ))
}

/// Observes both lanes of a crate `case` under the candidate `line`.
fn crate_outcomes(
    tools: &Tools,
    case: &Case,
    corpus: &Path,
    line: &[u8],
) -> Result<(Outcome, Outcome), Failure> {
    let Some(lock) = &case.lock else {
        return Err(Failure::tool(format!("case {}: no lockfile", case.id)));
    };
    let forced = Forced {
        pin: &tools.pin,
        role: &tools.role,
        corpus,
        line,
    };
    crate_pair(&forced, &corpus.join(&case.path), &corpus.join(lock))
        .map_err(|failure| Failure::tool(format!("case {}: {}", case.id, failure.message)))
}

/// Executes `case` through both lanes under the candidate `line`, dispatching
/// on its kind.
fn executed(
    tools: &Tools,
    case: &Case,
    corpus: &Path,
    line: Vec<u8>,
) -> Result<(Outcome, Outcome), Failure> {
    match case.kind {
        Kind::Generated => generated_outcomes(tools, case, line),
        Kind::Crate => crate_outcomes(tools, case, corpus, &line),
        _ => Err(Failure::tool(format!(
            "case {}: only crate and generated cases have a forced replay",
            case.id
        ))),
    }
}

/// Observes both lanes of `case`, or reuses the qualifying execution that
/// `results` holds for its object (Promotion and revocation rule 13).
fn pair(
    tools: &Tools,
    case: &Case,
    candidate: &Candidate<'_>,
    results: Option<&Path>,
) -> Result<Pair, Failure> {
    let line = candidate.line()?;
    let shared = Shared::of(case, candidate, tools, results)?;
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

fn create(results: Option<&Path>) -> Result<(), Failure> {
    if let Some(directory) = results {
        std::fs::create_dir_all(directory).map_err(|error| Failure::at(directory, error))?;
    }
    Ok(())
}

/// Observes every crate and generated case of `cases` in id order with at most
/// `nproc` case children. A difference never stops the other cases.
pub(crate) fn pairs(
    tools: &Tools,
    cases: &[&Case],
    candidate: &Candidate<'_>,
    results: Option<&Path>,
) -> Result<Vec<Pair>, Failure> {
    create(results)?;
    let mut seen = bounded(cases.to_vec(), |case| pair(tools, case, candidate, results))?;
    seen.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    Ok(seen)
}
