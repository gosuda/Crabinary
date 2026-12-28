//! Bounded single-pass test execution for `Kind::Crate` gate comparisons
//! without reruns (D39, D51).

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::Command;

use platform::process::{ExitKind, exit_code, exit_kind};
use receipt::canonical;

use crate::corpus::output::{Build, Executable, listed_tests, outcome as test_verdict};
use crate::corpus::package::{Package, library_path};
use crate::corpus::run::{CaseRun, TestRun, label, table};
use crate::failure::Failure;
use crate::generate::process::{outcome as process_outcome, run};
use crate::run::{Lane, Outcome, OutcomeKind};

fn search_libraries(
    pin: &Path,
    build: &Build,
    target_dir: &Path,
    extra_dirs: &[PathBuf],
) -> Result<OsString, Failure> {
    let mut dirs = extra_dirs.to_vec();
    let base = library_path(
        build,
        target_dir,
        &platform::artifact::target_library_dir(pin, receipt::grant::BOOTSTRAP_TARGET),
        std::env::var_os(platform::artifact::DYNAMIC_LIBRARY_PATH_VARIABLE).as_deref(),
    )?;
    for dir in base {
        if !dirs.contains(&dir) {
            dirs.push(dir);
        }
    }
    platform::artifact::dynamic_library_search_path(&dirs)
        .map_err(|error| Failure::tool(format!("library path: {error}")))
}

fn serialize_case_run(case_run: &CaseRun) -> Result<String, Failure> {
    let bytes = canonical::to_vec(case_run).map_err(|error| Failure::tool(error.to_string()))?;
    String::from_utf8(bytes).map_err(|error| Failure::tool(error.to_string()))
}

/// Executes all test binaries of `build` once each (no rerun, D39) under the
/// bounded child runner and formats the `CaseRun` outcome for comparison.
pub(super) fn run_build_tests(
    pin: &Path,
    package: &Package,
    build: &Build,
    target_dir: &Path,
    extra_dirs: &[PathBuf],
    lane: Lane,
) -> Result<Outcome, Failure> {
    let libraries = search_libraries(pin, build, target_dir, extra_dirs)?;
    let mut tests = Vec::new();
    for executable in build.executables.iter().filter(|found| found.test) {
        if let Some(aborted) = execute_target(
            pin, package, build, executable, &libraries, lane, &mut tests,
        )? {
            return Ok(aborted);
        }
    }
    tests.sort_by(|left, right| (&left.target, &left.name).cmp(&(&right.target, &right.name)));
    let exit_status = tests
        .iter()
        .find(|item| item.status != 0)
        .map_or(0, |item| item.status);
    let case_run = CaseRun { build: 0, tests };
    Ok(Outcome {
        exit_status,
        kind: OutcomeKind::Ok,
        lane,
        panic: None,
        stdout: serialize_case_run(&case_run)?,
    })
}

fn execute_target(
    pin: &Path,
    package: &Package,
    build: &Build,
    executable: &Executable,
    libraries: &OsString,
    lane: Lane,
    tests: &mut Vec<TestRun>,
) -> Result<Option<Outcome>, Failure> {
    let own = package.own_harnesses();
    let mut env = package.test_env(build, executable);
    env.push((
        "CARGO".to_owned(),
        platform::artifact::toolchain_executable(pin, "cargo")
            .display()
            .to_string(),
    ));
    let launch = || {
        let mut command = Command::new(&executable.path);
        command
            .current_dir(&package.root)
            .envs(env.iter().map(|(name, value)| (name, value)))
            .env(platform::artifact::DYNAMIC_LIBRARY_PATH_VARIABLE, libraries);
        command
    };
    if own.contains(&(table(executable), executable.target.name.clone())) {
        return run_whole(executable, &mut launch(), lane, tests);
    }
    run_listed(executable, &launch, lane, tests)
}

fn run_whole(
    executable: &Executable,
    command: &mut Command,
    lane: Lane,
    tests: &mut Vec<TestRun>,
) -> Result<Option<Outcome>, Failure> {
    let (status, stdout) = run(command, None)?;
    if matches!(exit_kind(status), ExitKind::Signal(_) | ExitKind::Unknown) {
        return Ok(Some(Outcome {
            exit_status: exit_code(status),
            kind: OutcomeKind::Timeout,
            lane,
            panic: None,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
        }));
    }
    let code = exit_code(status);
    tests.push(TestRun {
        target: label(executable),
        name: executable.target.name.clone(),
        outcome: if code == 0 { "passed" } else { "failed" },
        status: code,
    });
    Ok(None)
}

fn run_listed(
    executable: &Executable,
    launch: &dyn Fn() -> Command,
    lane: Lane,
    tests: &mut Vec<TestRun>,
) -> Result<Option<Outcome>, Failure> {
    let (list_status, list_out) = run(launch().args(["--list", "--format", "terse"]), None)?;
    if !list_status.success() {
        if lane == Lane::ReferenceCode {
            return Err(Failure::tool(format!(
                "{}: --list ended with {list_status}",
                label(executable)
            )));
        }
        return Ok(Some(process_outcome(
            list_status,
            lane,
            String::from_utf8_lossy(&list_out).into_owned(),
        )));
    }
    let list_text = String::from_utf8_lossy(&list_out);
    let names: BTreeSet<&str> = listed_tests(&list_text);
    for name in names {
        if let Some(aborted) = run_single_test(executable, launch, name, lane, tests)? {
            return Ok(Some(aborted));
        }
    }
    Ok(None)
}

fn run_single_test(
    executable: &Executable,
    launch: &dyn Fn() -> Command,
    name: &str,
    lane: Lane,
    tests: &mut Vec<TestRun>,
) -> Result<Option<Outcome>, Failure> {
    let (status, stdout) = run(launch().args(["--exact", name]), None)?;
    if matches!(exit_kind(status), ExitKind::Signal(_) | ExitKind::Unknown) {
        return Ok(Some(Outcome {
            exit_status: exit_code(status),
            kind: OutcomeKind::Timeout,
            lane,
            panic: None,
            stdout: String::from_utf8_lossy(&stdout).into_owned(),
        }));
    }
    let code = exit_code(status);
    let verdict = test_verdict(name, code, &String::from_utf8_lossy(&stdout));
    tests.push(TestRun {
        target: label(executable),
        name: name.to_owned(),
        outcome: verdict,
        status: code,
    });
    Ok(None)
}
