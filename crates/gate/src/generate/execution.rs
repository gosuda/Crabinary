//! Forced-lane execution of the generated and crate corpora through the
//! compiler role, `.comment` object check and shared result files (D20, D51).

use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::canonical;
use receipt::capability::Capability;

use crate::failure::Failure;
use crate::generate::comment::{Comment, comment};
use crate::generate::process::{Scratch, outcome, run};
use crate::generate::replay::observe_crate_pair;
use crate::manifest::{Case, Kind};
use crate::pin;
use crate::run::{Lane, Outcome, OutcomeKind, Pair};

mod pairing;

const CONTROL: [&str; 6] = [
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_REPORT_FD",
    "CRABINARY_UNIT_KEY",
    "CRABINARY_RESTART",
    "CRABINARY_REQUEST_POLICY",
];

/// The pinned compiler and the compiler role executable.
pub(crate) struct Tools {
    pin: PathBuf,
    role: PathBuf,
}

/// The candidate record of one forced compiler role (D51).
pub(crate) struct Candidate<'a> {
    pub(crate) tested: &'a Capability,
    pub(crate) permitted: &'a [Capability],
}

pub(super) struct Build {
    pub(super) compiler: PathBuf,
    pub(super) lane: Lane,
    pub(super) candidate: Option<Vec<u8>>,
}

/// Computes the D20 sorted permitted capability set for `case`, optionally withholding `tested`.
#[must_use]
pub(crate) fn permitted_for_case(
    case: &Case,
    tested: &Capability,
    withhold_tested: bool,
) -> Vec<Capability> {
    let mut permitted = case.capabilities.clone();
    permitted.sort();
    permitted.dedup();
    if withhold_tested {
        permitted.retain(|cap| cap != tested);
    }
    permitted
}

impl Tools {
    pub(crate) fn detect() -> Result<Tools, Failure> {
        let role = platform::process::current_executable()
            .map_err(|error| Failure::tool(format!("own executable: {error}")))?
            .parent()
            .unwrap_or(Path::new("/"))
            .join(platform::artifact::executable_name("crab"));
        if !role.is_file() {
            return Err(Failure::at(&role, "the compiler role executable is absent"));
        }
        Ok(Tools {
            pin: pin::toolchain()?,
            role,
        })
    }

    pub(crate) fn pin(&self) -> &Path {
        &self.pin
    }

    pub(crate) fn role(&self) -> &Path {
        &self.role
    }

    pub(super) fn build(&self, lane: Lane, candidate_line: Option<Vec<u8>>) -> Build {
        let role = candidate_line.is_some();
        Build {
            compiler: if role {
                self.role.clone()
            } else {
                platform::artifact::toolchain_executable(&self.pin, "rustc")
            },
            lane,
            candidate: candidate_line,
        }
    }
}

impl Candidate<'_> {
    /// The one canonical line of the candidate descriptor.
    pub(crate) fn line(&self) -> Result<Vec<u8>, Failure> {
        if !self.permitted.windows(2).all(|pair| pair[0] < pair[1]) {
            return Err(Failure::tool("candidate capabilities are not increasing"));
        }
        let tested =
            sonic_rs::to_string(self.tested).map_err(|error| Failure::tool(error.to_string()))?;
        let list = self
            .permitted
            .iter()
            .map(sonic_rs::to_string)
            .collect::<Result<Vec<_>, _>>()
            .map_err(|error| Failure::tool(error.to_string()))?
            .join(",");
        let line = format!(
            "{{\"capabilities\":[{list}],\"capability\":{tested},\"front\":\"ReferenceFront\",\"lane\":\"ProductCode\"}}\n"
        );
        let bytes = line.into_bytes();
        canonical::digest_json(&bytes).map_err(|error| Failure::tool(error.to_string()))?;
        Ok(bytes)
    }
}

/// Compiles the program of `seed` at `source` into `out` with the task 17 flags.
fn compile(build: &Build, seed: u64, source: &Path, out: &Path) -> Result<Outcome, Failure> {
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
        .arg(source);
    for name in CONTROL {
        command.env_remove(name);
    }
    if let Some(line) = &build.candidate {
        command
            .env("CRABINARY_ROLE", "compiler")
            .env("CRABINARY_FORCE_LANE", "ProductCode")
            .env("CRABINARY_CANDIDATE_FD", "0");
        let (status, stderr) = run(&mut command, Some(line))?;
        return Ok(outcome(
            status,
            build.lane,
            String::from_utf8_lossy(&stderr).into_owned(),
        ));
    }
    let (status, stderr) = run(&mut command, None)?;
    Ok(outcome(
        status,
        build.lane,
        String::from_utf8_lossy(&stderr).into_owned(),
    ))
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
    let source = PathBuf::from(format!("crates/gate/corpus/generated/{seed}.rs"));
    observe_at(build, seed, &source)
}

fn observe_at(build: &Build, seed: u64, source: &Path) -> Result<Outcome, Failure> {
    let lane = build.lane;
    let tag = format!("{seed}-{lane:?}");
    let scratch = Scratch::new(&tag)?;
    let mut observed = compile(build, seed, source, &scratch.0)?;
    if observed.kind != OutcomeKind::Ok {
        return Ok(observed);
    }
    let binary = scratch.0.join(format!("case_{seed}"));
    let (status, stdout) = run(&mut Command::new(&binary), None)?;
    let stdout = String::from_utf8_lossy(&stdout).into_owned();
    observed = outcome(status, lane, stdout);
    observed.panic = Some(panic_location(&observed.stdout)?);
    if lane == Lane::ProductCode {
        let named = comment(&scratch.0)?;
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

fn reference_outcome(tools: &Tools, corpus_dir: &Path, case: &Case) -> Result<Outcome, Failure> {
    let source = corpus_dir.join(&case.path);
    match observe_at(
        &tools.build(Lane::ReferenceCode, None),
        seed(case)?,
        &source,
    ) {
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

fn product_outcome(
    tools: &Tools,
    corpus_dir: &Path,
    case: &Case,
    line: Vec<u8>,
) -> Result<Outcome, Failure> {
    let source = corpus_dir.join(&case.path);
    observe_at(
        &tools.build(Lane::ProductCode, Some(line)),
        seed(case)?,
        &source,
    )
}

pub(super) fn observe_live(
    tools: &Tools,
    corpus_dir: &Path,
    case: &Case,
    line: Vec<u8>,
) -> Result<(Outcome, Outcome), Failure> {
    match case.kind {
        Kind::Generated => Ok((
            reference_outcome(tools, corpus_dir, case)?,
            product_outcome(tools, corpus_dir, case, line)?,
        )),
        Kind::Crate => observe_crate_pair(tools, corpus_dir, case, &line),
        _ => Err(Failure::tool(format!(
            "case {}: unsupported live replay kind",
            case.id
        ))),
    }
}

/// Observes every `cases` entry in id order with at most `nproc` case children
/// alive at one time. A difference never stops the other cases.
pub(crate) fn pairs(
    tools: &Tools,
    corpus_dir: &Path,
    cases: &[&Case],
    tested: &Capability,
    results: Option<&Path>,
) -> Result<Vec<Pair>, Failure> {
    pairing::run_all(tools, corpus_dir, cases, tested, results)
}
