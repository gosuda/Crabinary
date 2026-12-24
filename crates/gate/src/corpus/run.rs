//! One corpus case: unpack, build with pinned Cargo, run each test alone.

use std::collections::BTreeSet;
use std::os::unix::process::ExitStatusExt;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output};

use serde::Serialize;

use super::output::{Build, Executable, listed_tests, outcome};
use super::package::{Package, library_path};
use crate::failure::Failure;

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

    pub(super) fn failed(&self) -> bool {
        self.build != 0 || self.tests.iter().any(|test| test.status != 0)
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

/// A directory below `TMPDIR` that lives as long as one case.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &std::ffi::OsStr) -> Result<Scratch, Failure> {
        let mut unique = std::ffi::OsString::from(format!("gate-corpus-{}-", std::process::id()));
        unique.push(name);
        let path = std::env::temp_dir().join(unique);
        std::fs::create_dir(&path).map_err(|error| Failure::at(&path, error))?;
        Ok(Scratch(path))
    }
}

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("gate: {}: {error}", self.0.display());
        }
    }
}

pub(super) fn status_code(status: ExitStatus) -> i32 {
    let signalled = || status.signal().map(|signal| 128 + signal);
    status.code().or_else(signalled).unwrap_or(-1)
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
        let stem = archive
            .file_stem()
            .ok_or_else(|| Failure::at(archive, "no file name"))?;
        let scratch = Scratch::new(stem)?;
        let package = unpack(archive, lock, &scratch.0)?;
        self.test(&package, &scratch.0)
    }

    pub(super) fn cargo_test(&self, package: &Package, scratch: &Path) -> Result<Command, Failure> {
        let vendor = sonic_rs::to_string(&self.vendor.display().to_string())
            .map_err(|error| Failure::at(&self.vendor, error))?;
        let mut command = Command::new(self.pin.join("bin/cargo"));
        command
            .args(["test", "--no-run", "--locked", "--offline"])
            .arg("--message-format=json")
            .args(["--config", "source.crates-io.replace-with=\"corpus\""])
            .arg("--config")
            .arg(format!("source.corpus.directory={vendor}"))
            .current_dir(&package.root)
            .env("CARGO_HOME", scratch.join("home"))
            .env("CARGO_TARGET_DIR", scratch.join("target"))
            .env("RUSTC", self.pin.join("bin/rustc"))
            .env("RUSTDOC", self.pin.join("bin/rustdoc"))
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "");
        for name in INHERITED {
            command.env_remove(name);
        }
        Ok(command)
    }

    fn test(&self, package: &Package, scratch: &Path) -> Result<CaseRun, Failure> {
        let compiled = output(&mut self.cargo_test(package, scratch)?)?;
        let run = CaseRun::unbuilt(status_code(compiled.status));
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
            &self.pin.join("lib/rustlib/x86_64-unknown-linux-gnu/lib"),
            std::env::var_os("LD_LIBRARY_PATH").as_deref(),
        );
        let libraries = crate::cargo_compat::join_paths(&libraries)?;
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
            self.pin.join("bin/cargo").display().to_string(),
        ));
        let launch = || {
            let mut command = Command::new(&executable.path);
            command
                .current_dir(&suite.package.root)
                .envs(env.iter().map(|(name, value)| (name, value)))
                .env("LD_LIBRARY_PATH", &suite.libraries);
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
    let status = status_code(attempts.ran(command)?.0);
    let unstable = attempts == Attempts::Classified
        && status != 0
        && status_code(attempts.ran(command)?.0) == 0;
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
                status: status_code(list_status),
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
    let status = status_code(ran_status);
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
