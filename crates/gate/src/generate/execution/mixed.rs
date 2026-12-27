//! The mixed generation-lane ABI matrix of S1 task 17: one callee library
//! and one caller binary, compiled in all four ordered lane pairs.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};
use std::time::{Duration, Instant};

use receipt::capability::Capability;

use super::{CASE_LIMIT, CONTROL, Candidate, EXECUTION, Tools, lane_name};
use crate::failure::Failure;
use crate::generate::comment::{Comment, comment};
use crate::generate::process::{Scratch, run_within};
use crate::run::Lane;

const TESTED: &str = "generate.abi-i128";
const PERMITTED: [&str; 4] = [
    "generate.abi-i128",
    "generate.arch-sse2",
    "generate.core",
    "generate.unwind",
];
/// The ordered (callee, caller) lane pairs, the all-reference pair first.
const PAIRS: [(Lane, Lane); 4] = [
    (Lane::ReferenceCode, Lane::ReferenceCode),
    (Lane::ReferenceCode, Lane::ProductCode),
    (Lane::ProductCode, Lane::ReferenceCode),
    (Lane::ProductCode, Lane::ProductCode),
];
const CALLEE: &str = include_str!("../../../corpus/fixtures/mixed_abi/callee.rs");
const CALLER: &str = include_str!("../../../corpus/fixtures/mixed_abi/caller.rs");

/// The requested lane of one unit and its candidate line.
#[derive(Clone, Copy)]
struct Unit<'a> {
    lane: Lane,
    line: &'a [u8],
}

struct Job {
    args: Vec<OsString>,
    out: PathBuf,
    limit: Duration,
}

fn note(output: &Output) -> String {
    let text = String::from_utf8_lossy(&output.stderr);
    let snippet: String = text.chars().take(300).collect();
    format!("{}: {snippet}", output.status)
}

fn scrub(command: &mut Command) {
    for name in CONTROL.iter().chain(&EXECUTION) {
        command.env_remove(name);
    }
}

fn check_output(label: &str, output: &[u8], baseline: Option<&[u8]>) -> Option<String> {
    if output.is_empty() {
        return Some(format!("{label}: empty execution output"));
    }
    baseline
        .filter(|expected| *expected != output)
        .map(|_| format!("{label}: execution output differs from the all-reference pair"))
}

fn compile(tools: &Tools, unit: Unit<'_>, label: &str, job: &Job) -> Result<(), Failure> {
    std::fs::create_dir_all(&job.out).map_err(|error| Failure::at(&job.out, error))?;
    let mut command = Command::new(&tools.role);
    command.args(&job.args).current_dir(&tools.root);
    scrub(&mut command);
    command
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_FORCE_LANE", lane_name(unit.lane))
        .env("CRABINARY_CANDIDATE_FD", "0");
    let output = run_within(&mut command, Some(unit.line), job.limit)?;
    if !output.status.success() {
        return Err(Failure::finding(format!(
            "{label} compile failed with {}",
            note(&output)
        )));
    }
    let named = match comment(&job.out)? {
        Comment::Product => Lane::ProductCode,
        Comment::Reference => Lane::ReferenceCode,
    };
    if named != unit.lane {
        return Err(Failure::finding(format!(
            "{label} lane mismatch, requested {} observed {}",
            lane_name(unit.lane),
            lane_name(named)
        )));
    }
    Ok(())
}

fn write_source(path: &Path, source: &str) -> Result<(), Failure> {
    std::fs::write(path, source).map_err(|error| Failure::at(path, error))
}

fn arguments(fixed: &[&str], tail: &[&Path]) -> Vec<OsString> {
    fixed
        .iter()
        .map(OsString::from)
        .chain(tail.iter().map(|path| path.as_os_str().to_os_string()))
        .collect()
}

fn execute(binary: &Path, label: &str, limit: Duration) -> Result<Vec<u8>, Failure> {
    let mut command = Command::new(binary);
    scrub(&mut command);
    let output = run_within(&mut command, None, limit)?;
    if output.status.success() {
        return Ok(output.stdout);
    }
    Err(Failure::finding(format!(
        "{label} execution failed with {}",
        note(&output)
    )))
}

fn run_pair(
    tools: &Tools,
    label: &str,
    library_unit: Unit<'_>,
    binary_unit: Unit<'_>,
) -> Result<Vec<u8>, Failure> {
    let started = Instant::now();
    let remaining = || CASE_LIMIT.saturating_sub(started.elapsed());
    let scratch = Scratch::new("mixed")?;
    let library_source = scratch.0.join("callee.rs");
    let binary_source = scratch.0.join("caller.rs");
    write_source(&library_source, CALLEE)?;
    write_source(&binary_source, CALLER)?;
    let library_out = scratch.0.join("library");
    let library_args = arguments(
        &[
            "--crate-name",
            "abi_callee",
            "--crate-type",
            "rlib",
            "--edition",
            "2024",
            "-C",
            "embed-bitcode=no",
            "--out-dir",
        ],
        &[&library_out, &library_source],
    );
    let library_job = Job {
        args: library_args,
        out: library_out,
        limit: remaining(),
    };
    compile(
        tools,
        library_unit,
        &format!("{label} library"),
        &library_job,
    )?;
    let binary_out = scratch.0.join("binary");
    let dependency = format!(
        "abi_callee={}",
        library_job.out.join("libabi_callee.rlib").display()
    );
    let mut binary_args = arguments(
        &[
            "--crate-name",
            "abi_caller",
            "--crate-type",
            "bin",
            "--edition",
            "2024",
            "--extern",
            &dependency,
            "--emit=link",
        ],
        &[&binary_source],
    );
    binary_args.push("-o".into());
    binary_args.push(binary_out.join("abi_caller").into());
    let binary_job = Job {
        args: binary_args,
        out: binary_out,
        limit: remaining(),
    };
    compile(tools, binary_unit, &format!("{label} binary"), &binary_job)?;
    execute(&binary_job.out.join("abi_caller"), label, remaining())
}

fn candidate_lines() -> Result<(Vec<u8>, Vec<u8>), Failure> {
    let parsed = |name: &str| {
        name.parse::<Capability>()
            .map_err(|error| Failure::tool(format!("mixed abi capability {name}: {error}")))
    };
    let tested = parsed(TESTED)?;
    let permitted = PERMITTED
        .iter()
        .map(|name| parsed(name))
        .collect::<Result<Vec<_>, _>>()?;
    let candidate = Candidate {
        tested: &tested,
        permitted: &permitted,
        corpus: Path::new(""),
    };
    Ok((
        candidate.line_for(Lane::ProductCode)?,
        candidate.line_for(Lane::ReferenceCode)?,
    ))
}

fn record_pair(
    label: &str,
    outcome: Result<Vec<u8>, Failure>,
    baseline: Option<&[u8]>,
    findings: &mut Vec<String>,
) -> Result<Option<Vec<u8>>, Failure> {
    let output = match outcome {
        Ok(bytes) => bytes,
        Err(failure) if failure.code == 1 => {
            findings.push(failure.message);
            return Ok(None);
        }
        Err(failure) => return Err(failure),
    };
    if let Some(finding) = check_output(label, &output, baseline) {
        findings.push(finding);
    }
    Ok(Some(output))
}

/// Runs the mixed matrix once. A miss, a crash, a lane mismatch or an
/// execution difference in any pair is a finding and earns no grant.
pub(crate) fn mixed_abi(tools: &Tools) -> Result<(), Failure> {
    let (product, reference) = candidate_lines()?;
    let unit = |lane: Lane| Unit {
        lane,
        line: match lane {
            Lane::ProductCode => product.as_slice(),
            Lane::ReferenceCode => reference.as_slice(),
        },
    };
    let mut baseline: Option<Vec<u8>> = None;
    let mut findings = Vec::new();
    for &(library_lane, binary_lane) in &PAIRS {
        let label = format!(
            "mixed abi library={} binary={}",
            lane_name(library_lane),
            lane_name(binary_lane)
        );
        let outcome = run_pair(tools, &label, unit(library_lane), unit(binary_lane));
        let output = record_pair(&label, outcome, baseline.as_deref(), &mut findings)?;
        if (library_lane, binary_lane) == (Lane::ReferenceCode, Lane::ReferenceCode) {
            baseline = output;
        }
    }
    if findings.is_empty() {
        return Ok(());
    }
    Err(Failure::finding(findings.join("\n")))
}

#[cfg(test)]
mod tests {
    use super::check_output;

    fn check_identical_output_passes() {
        let output: &[u8] = b"out\n";
        assert_eq!(check_output("pair", output, Some(output)), None);
        assert_eq!(check_output("pair", output, None), None);
    }

    fn check_differing_or_empty_output_is_a_finding() {
        let baseline: &[u8] = b"out\n";
        let differing = check_output("pair", b"other\n", Some(baseline));
        assert!(differing.is_some_and(|finding| finding.contains("differs")));
        let empty = check_output("pair", b"", Some(baseline));
        assert!(empty.is_some_and(|finding| finding.contains("empty")));
    }

    #[test]
    fn identical_output_passes() {
        check_identical_output_passes();
    }

    #[test]
    fn differing_or_empty_output_is_a_finding() {
        check_differing_or_empty_output_is_a_finding();
    }
}
