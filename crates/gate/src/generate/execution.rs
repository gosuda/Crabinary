//! Forced-lane execution of the generated corpus through the compiler role,
//! its `.comment` object check and the shared result files of a gate run
//! (S1 task 17, D20, D51).

use std::collections::VecDeque;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Mutex;

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use serde::{Deserialize, Serialize};

use crate::failure::{Failure, read};
use crate::generate::comment::{Comment, comment};
use crate::generate::process::{Scratch, outcome, run, with};
use crate::manifest::Case;
use crate::pin;
use crate::run::{Lane, Outcome, OutcomeKind, Pair};

const SOURCE: &str = "crates/gate/corpus/generated/";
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

#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    id: String,
    digest: Digest,
    tested: Capability,
    permitted: Vec<Capability>,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultFile {
    key: Key,
    reference: Outcome,
    candidate: Outcome,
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
            .join("crab");
        if !role.is_file() {
            return Err(Failure::at(&role, "the compiler role executable is absent"));
        }
        Ok(Tools {
            pin: pin::toolchain()?,
            role,
        })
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

/// Compiles the program of `seed` into `out` with the one command of task 17.
fn compile(build: &Build, seed: u64, out: &Path) -> Result<Outcome, Failure> {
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
    let lane = build.lane;
    let tag = format!("{seed}-{lane:?}");
    let scratch = Scratch::new(&tag)?;
    let mut observed = compile(build, seed, &scratch.0)?;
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

fn decode<T: Serialize + serde::de::DeserializeOwned>(
    path: &Path,
    bytes: &[u8],
) -> Result<T, Failure> {
    canonical::from_slice(bytes).map_err(|error| Failure::at(path, error))
}

/// The result-file key of `case` under `candidate`, and the digest name of
/// the file that holds its qualifying execution.
fn result_key(case: &Case, candidate: &Candidate<'_>) -> Result<(Key, String), Failure> {
    let key = Key {
        id: case.id.clone(),
        digest: case.digest,
        tested: candidate.tested.clone(),
        permitted: candidate.permitted.to_vec(),
    };
    let name =
        Digest::of(&canonical::to_vec(&key).map_err(|error| Failure::tool(error.to_string()))?)
            .to_hex();
    Ok((key, name))
}

/// The execution `results` already holds for `key`, if it holds a qualifying
/// one under `name`.
fn cached_pair(
    case: &Case,
    key: &Key,
    name: &str,
    results: Option<&Path>,
) -> Result<Option<Pair>, Failure> {
    let Some(directory) = results else {
        return Ok(None);
    };
    let path = directory.join(name);
    if !path.exists() {
        return Ok(None);
    }
    let file: ResultFile = decode(&path, &read(&path)?)?;
    if &file.key != key {
        return Err(Failure::at(&path, "the result holds another object"));
    }
    Ok(Some(Pair {
        id: case.id.clone(),
        reference: file.reference,
        candidate: file.candidate,
    }))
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

/// Stores the `reference`/`product` execution of `key` in `results` under
/// `name`, by writing a temporary file and renaming it into place.
fn store_result(
    results: Option<&Path>,
    name: &str,
    key: Key,
    reference: &Outcome,
    product: &Outcome,
) -> Result<(), Failure> {
    let Some(directory) = results else {
        return Ok(());
    };
    let file = ResultFile {
        key,
        reference: reference.clone(),
        candidate: product.clone(),
    };
    let path = directory.join(name);
    let temporary = directory.join(format!(
        ".{name}.tmp-{}",
        platform::process::current_process_id()
    ));
    std::fs::write(
        &temporary,
        canonical::to_vec(&file).map_err(|error| Failure::at(&path, error))?,
    )
    .and_then(|()| std::fs::rename(&temporary, &path))
    .map_err(|error| Failure::at(&path, error))?;
    Ok(())
}

/// Observes both lanes of `case`, or reuses the qualifying execution that
/// `results` holds for its object (Promotion and revocation rule 13).
fn pair(
    tools: &Tools,
    case: &Case,
    tested: &Capability,
    results: Option<&Path>,
) -> Result<Pair, Failure> {
    let permitted = permitted_for_case(case, tested, false);
    let candidate = Candidate {
        tested,
        permitted: &permitted,
    };
    let line = candidate.line()?;
    let (key, name) = result_key(case, &candidate)?;
    if let Some(cached) = cached_pair(case, &key, &name, results)? {
        return Ok(cached);
    }
    let reference = reference_outcome(tools, case)?;
    let product = product_outcome(tools, case, line)?;
    store_result(results, &name, key, &reference, &product)?;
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

fn drain_queue(
    tools: &Tools,
    queue: &Mutex<VecDeque<&&Case>>,
    tested: &Capability,
    results: Option<&Path>,
    found: &Mutex<Vec<Pair>>,
    failed: &Mutex<Vec<Failure>>,
) {
    while let Some(case) = with(queue, VecDeque::pop_front) {
        let seen = pair(tools, case, tested, results);
        match seen {
            Ok(seen) => with(found, |found| found.push(seen)),
            Err(failure) => with(failed, |failed| failed.push(failure)),
        }
    }
}

/// Observes every generated `cases` in id order with at most `nproc` case
/// children alive at one time. A difference never stops the other cases.
pub(crate) fn pairs(
    tools: &Tools,
    cases: &[&Case],
    tested: &Capability,
    results: Option<&Path>,
) -> Result<Vec<Pair>, Failure> {
    create(results)?;
    let queue = Mutex::new(cases.iter().collect::<VecDeque<_>>());
    let found = Mutex::new(Vec::new());
    let failed = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| drain_queue(tools, &queue, tested, results, &found, &failed));
        }
    });
    with(&failed, Vec::pop).map_or(Ok(()), Err)?;
    let mut seen = with(&found, std::mem::take);
    seen.sort_unstable_by(|left, right| left.id.cmp(&right.id));
    Ok(seen)
}
