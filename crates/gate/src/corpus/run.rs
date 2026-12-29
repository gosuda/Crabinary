//! One corpus case: unpack, build with pinned Cargo, run each test alone.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output};

use platform::artifact::{
    DYNAMIC_LIBRARY_PATH_VARIABLE, dynamic_library_search_path, target_library_dir,
    toolchain_executable,
};
use platform::process::exit_code;
use receipt::canonical;
use receipt::grant::BOOTSTRAP_TARGET;
use serde::Serialize;

use super::output::{Build, Executable, listed_tests, outcome};
use super::package::{Package, library_path};
use crate::failure::Failure;
use crate::generate::execution::scrub;
use crate::generate::process::Scratch;
use crate::run::{Lane, Outcome, OutcomeKind};

const OFFLINE_FAILURES: [&str; 4] = [
    "attempting to make an HTTP request",
    "offline mode (via",
    "you are in the offline mode",
    "no matching package",
];

const INHERITED: [&str; 6] = [
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_TARGET",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_BUILD_DIR",
];

#[derive(Debug, Serialize)]
pub(super) struct TestRun {
    target: String,
    name: String,
    pub(super) outcome: &'static str,
    pub(super) status: i32,
}

#[derive(Debug, Serialize)]
pub(super) struct CaseRun {
    build: i32,
    tests: Vec<TestRun>,
}

/// How many attempts a test executable gets.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Attempts {
    /// `gate corpus reference`: a failure reruns once to classify it.
    Classified,
    /// A gate run: one bounded attempt, no rerun (D39).
    Single,
}

impl Attempts {
    fn ran(self, command: &mut Command) -> Result<(ExitStatus, Vec<u8>), Failure> {
        match self {
            Attempts::Classified => {
                let output = output(command)?;
                Ok((output.status, output.stdout))
            }
            Attempts::Single => {
                let output = crate::generate::process::run(command, None)?;
                Ok((output.status, output.stdout))
            }
        }
    }
}

impl CaseRun {
    /// A case whose build ended with `status`, so that no test ran.
    pub(super) fn unbuilt(status: i32) -> CaseRun {
        CaseRun {
            build: status,
            tests: Vec::new(),
        }
    }

    pub(super) fn built(tests: Vec<TestRun>) -> CaseRun {
        CaseRun { build: 0, tests }
    }

    fn status(&self) -> i32 {
        self.tests
            .iter()
            .map(|test| test.status)
            .find(|status| *status != 0)
            .unwrap_or(self.build)
    }

    pub(super) fn failed(&self) -> bool {
        self.status() != 0
    }

    pub(super) fn observed(&self, lane: Lane) -> Result<Outcome, Failure> {
        let exit_status = self.status();
        if lane == Lane::ReferenceCode && exit_status != 0 {
            return Err(Failure::tool(format!(
                "reference crate tests failed with status {exit_status}"
            )));
        }
        let bytes = canonical::to_vec(self).map_err(|error| Failure::tool(error.to_string()))?;
        Ok(Outcome {
            exit_status,
            kind: if exit_status == 0 {
                OutcomeKind::Ok
            } else {
                OutcomeKind::Crash
            },
            lane,
            panic: None,
            stdout: String::from_utf8(bytes).map_err(|error| Failure::tool(error.to_string()))?,
        })
    }
}

#[derive(Debug)]
pub(super) struct Tools {
    pin: PathBuf,
    vendor: PathBuf,
}

struct Suite<'a> {
    package: &'a Package,
    build: &'a Build,
    libraries: std::ffi::OsString,
    attempts: Attempts,
}

fn output(command: &mut Command) -> Result<Output, Failure> {
    command
        .output()
        .map_err(|error| Failure::at(Path::new(command.get_program()), error))
}

impl Tools {
    pub(super) fn new(pin: PathBuf, directory: &Path) -> Result<Tools, Failure> {
        let vendor = directory.join("vendor");
        if !vendor.is_dir() {
            return Err(Failure::at(&vendor, "the vendored corpus is absent"));
        }
        Ok(Tools { pin, vendor })
    }

    pub(super) fn run(&self, archive: &Path, lock: &Path) -> Result<CaseRun, Failure> {
        let scratch = Scratch::new("crate")?;
        let package = unpack(archive, lock, &scratch.0)?;
        self.test(&package, &scratch.0)
    }

    pub(super) fn cargo_test(&self, package: &Package, scratch: &Path) -> Result<Command, Failure> {
        let vendor = sonic_rs::to_string(&self.vendor.display().to_string())
            .map_err(|error| Failure::at(&self.vendor, error))?;
        let mut command = Command::new(toolchain_executable(&self.pin, "cargo"));
        command
            .args(["test", "--no-run", "--locked", "--offline"])
            .arg("--message-format=json")
            .args(["--config", "source.crates-io.replace-with=\"corpus\""])
            .arg("--config")
            .arg(format!("source.corpus.directory={vendor}"))
            .current_dir(&package.root)
            .env("CARGO_HOME", scratch.join("home"))
            .env("CARGO_TARGET_DIR", scratch.join("target"))
            .env("RUSTC", toolchain_executable(&self.pin, "rustc"))
            .env("RUSTDOC", toolchain_executable(&self.pin, "rustdoc"))
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "");
        scrub(&mut command);
        for name in INHERITED {
            command.env_remove(name);
        }
        Ok(command)
    }

    fn test(&self, package: &Package, scratch: &Path) -> Result<CaseRun, Failure> {
        let compiled = output(&mut self.cargo_test(package, scratch)?)?;
        let run = CaseRun::unbuilt(exit_code(compiled.status));
        if run.build != 0 {
            return unless_offline(run, &compiled.stderr);
        }
        let build = Build::parse(&String::from_utf8_lossy(&compiled.stdout))?;
        self.run_tests(
            package,
            &build,
            &scratch.join("target"),
            Attempts::Classified,
        )
    }

    pub(super) fn run_tests(
        &self,
        package: &Package,
        build: &Build,
        target: &Path,
        attempts: Attempts,
    ) -> Result<CaseRun, Failure> {
        let libraries = library_path(
            build,
            target,
            &target_library_dir(&self.pin, BOOTSTRAP_TARGET),
            std::env::var_os(DYNAMIC_LIBRARY_PATH_VARIABLE).as_deref(),
        )?;
        let libraries = dynamic_library_search_path(&libraries)
            .map_err(|error| Failure::tool(format!("library path: {error}")))?;
        let suite = Suite {
            package,
            build,
            libraries,
            attempts,
        };
        let mut tests = Vec::new();
        for executable in build.executables.iter().filter(|found| found.test) {
            self.execute(&suite, executable, &mut tests)?;
        }
        tests.sort_by(|a, b| (&a.target, &a.name).cmp(&(&b.target, &b.name)));
        Ok(CaseRun::built(tests))
    }

    fn execute(
        &self,
        suite: &Suite<'_>,
        executable: &Executable,
        tests: &mut Vec<TestRun>,
    ) -> Result<(), Failure> {
        let own = suite.package.own_harnesses();
        let mut env = suite.package.test_env(suite.build, executable);
        env.push((
            "CARGO".to_owned(),
            toolchain_executable(&self.pin, "cargo")
                .display()
                .to_string(),
        ));
        let launch = || {
            let mut command = Command::new(&executable.path);
            command
                .current_dir(&suite.package.root)
                .envs(env.iter().map(|(name, value)| (name, value)))
                .env(DYNAMIC_LIBRARY_PATH_VARIABLE, &suite.libraries);
            scrub(&mut command);
            command
        };
        let target = &executable.target;
        if own.contains(&(table(executable), target.name.clone())) {
            tests.push(whole(executable, &mut launch(), suite.attempts)?);
        } else {
            listed(executable, &launch, suite.attempts, tests)?;
        }
        Ok(())
    }
}

/// Unpacks `archive` below `into` with `lock` as its lockfile.
pub(super) fn unpack(archive: &Path, lock: &Path, into: &Path) -> Result<Package, Failure> {
    let stem = archive
        .file_stem()
        .ok_or_else(|| Failure::at(archive, "no file name"))?;
    let unpacked = output(
        Command::new("tar")
            .arg("-xzf")
            .arg(archive)
            .arg("-C")
            .arg(into),
    )?;
    if !unpacked.status.success() {
        return Err(Failure::at(archive, unpacked.status));
    }
    let root = into.join(stem);
    std::fs::copy(lock, root.join("Cargo.lock")).map_err(|error| Failure::at(lock, error))?;
    Package::open(root)
}

/// A failed build excludes the case, unless Cargo could not work offline.
pub(super) fn unless_offline(run: CaseRun, stderr: &[u8]) -> Result<CaseRun, Failure> {
    let error = String::from_utf8_lossy(stderr);
    if OFFLINE_FAILURES.iter().any(|text| error.contains(text)) {
        return Err(Failure::tool(error.into_owned()));
    }
    Ok(run)
}

fn table(executable: &Executable) -> &'static str {
    match executable.target.table() {
        "bin" => "bin",
        "test" => "test",
        "example" => "example",
        "bench" => "bench",
        _ => "lib",
    }
}

fn label(executable: &Executable) -> String {
    format!("{}/{}", table(executable), executable.target.name)
}

/// A target with its own harness is one test: the target.
pub(super) fn whole(
    executable: &Executable,
    command: &mut Command,
    attempts: Attempts,
) -> Result<TestRun, Failure> {
    let status = exit_code(attempts.ran(command)?.0);
    let unstable =
        attempts == Attempts::Classified && status != 0 && exit_code(attempts.ran(command)?.0) == 0;
    Ok(TestRun {
        target: label(executable),
        name: executable.target.name.clone(),
        outcome: if unstable {
            "unstable"
        } else if status == 0 {
            "passed"
        } else {
            "failed"
        },
        status,
    })
}

pub(super) fn listed(
    executable: &Executable,
    launch: &dyn Fn() -> Command,
    attempts: Attempts,
    tests: &mut Vec<TestRun>,
) -> Result<(), Failure> {
    let mut list = launch();
    let (list_status, list_stdout) = attempts.ran(list.args(["--list", "--format", "terse"]))?;
    if !list_status.success() {
        if attempts == Attempts::Single {
            tests.push(TestRun {
                target: label(executable),
                name: "--list".to_owned(),
                outcome: "failed",
                status: exit_code(list_status),
            });
            return Ok(());
        }
        return Err(Failure::tool(format!(
            "{}: --list ended with {}",
            label(executable),
            list_status
        )));
    }
    let stdout = String::from_utf8_lossy(&list_stdout);
    let names: BTreeSet<&str> = listed_tests(&stdout);
    for name in names {
        tests.push(exact(executable, launch, attempts, name)?);
    }
    Ok(())
}

fn exact(
    executable: &Executable,
    launch: &dyn Fn() -> Command,
    attempts: Attempts,
    name: &str,
) -> Result<TestRun, Failure> {
    let mut command = launch();
    let (ran_status, ran_stdout) = attempts.ran(command.args(["--exact", name]))?;
    let status = exit_code(ran_status);
    let mut outcome = outcome(name, status, &String::from_utf8_lossy(&ran_stdout));
    if attempts == Attempts::Classified
        && status != 0
        && attempts.ran(launch().args(["--exact", name]))?.0.success()
    {
        outcome = "unstable";
    }
    Ok(TestRun {
        target: label(executable),
        name: name.to_owned(),
        outcome,
        status,
    })
}
