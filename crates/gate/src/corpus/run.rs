//! One corpus case: unpack, build with pinned Cargo, run each test alone.

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitStatus, Output};

use platform::process::exit_code;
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

pub(crate) const INHERITED: [&str; 5] = [
    "RUSTFLAGS",
    "CARGO_ENCODED_RUSTFLAGS",
    "CARGO_BUILD_TARGET",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
];

#[derive(Debug, Serialize)]
pub(crate) struct TestRun {
    pub(crate) target: String,
    pub(crate) name: String,
    pub(crate) outcome: &'static str,
    pub(crate) status: i32,
}

#[derive(Debug, Serialize)]
pub(crate) struct CaseRun {
    pub(crate) build: i32,
    pub(crate) tests: Vec<TestRun>,
}

impl CaseRun {
    /// A case whose build ended with `status`, so that no test ran.
    pub(crate) fn unbuilt(status: i32) -> CaseRun {
        CaseRun {
            build: status,
            tests: Vec::new(),
        }
    }

    pub(crate) fn failed(&self) -> bool {
        self.build != 0 || self.tests.iter().any(|test| test.status != 0)
    }
}

#[derive(Debug)]
pub(super) struct Tools {
    pin: PathBuf,
    vendor: PathBuf,
}

/// A directory below `TMPDIR` that lives as long as one case.
struct Scratch(PathBuf);

impl Scratch {
    fn new(name: &std::ffi::OsStr) -> Result<Scratch, Failure> {
        let mut unique = std::ffi::OsString::from(format!(
            "gate-corpus-{}-",
            platform::process::current_process_id()
        ));
        unique.push(name);
        let root = platform::fs::temporary_root()
            .map_err(|error| Failure::tool(format!("temporary root: {error}")))?;
        let path = root.join(unique);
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

fn status_code(status: ExitStatus) -> i32 {
    exit_code(status)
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
        let unpacked = output(
            Command::new("tar")
                .arg("-xzf")
                .arg(archive)
                .arg("-C")
                .arg(&scratch.0),
        )?;
        if !unpacked.status.success() {
            return Err(Failure::at(archive, unpacked.status));
        }
        let root = scratch.0.join(stem);
        std::fs::copy(lock, root.join("Cargo.lock")).map_err(|error| Failure::at(lock, error))?;
        let package = Package::open(root)?;
        self.test(&package, &scratch.0)
    }

    fn build(&self, package: &Package, scratch: &Path) -> Result<Output, Failure> {
        let vendor = sonic_rs::to_string(&self.vendor.display().to_string())
            .map_err(|error| Failure::at(&self.vendor, error))?;
        let mut command =
            Command::new(platform::artifact::toolchain_executable(&self.pin, "cargo"));
        command
            .args(["test", "--no-run", "--locked", "--offline"])
            .arg("--message-format=json")
            .args(["--config", "source.crates-io.replace-with=\"corpus\""])
            .arg("--config")
            .arg(format!("source.corpus.directory={vendor}"))
            .current_dir(&package.root)
            .env("CARGO_HOME", scratch.join("home"))
            .env("CARGO_TARGET_DIR", scratch.join("target"))
            .env(
                "RUSTC",
                platform::artifact::toolchain_executable(&self.pin, "rustc"),
            )
            .env(
                "RUSTDOC",
                platform::artifact::toolchain_executable(&self.pin, "rustdoc"),
            )
            .env("RUSTC_WRAPPER", "")
            .env("RUSTC_WORKSPACE_WRAPPER", "");
        for name in INHERITED {
            command.env_remove(name);
        }
        output(&mut command)
    }

    fn test(&self, package: &Package, scratch: &Path) -> Result<CaseRun, Failure> {
        let compiled = self.build(package, scratch)?;
        let mut run = CaseRun::unbuilt(status_code(compiled.status));
        if run.build != 0 {
            return unless_offline(run, &compiled.stderr);
        }
        let build = Build::parse(&String::from_utf8_lossy(&compiled.stdout))?;
        let libraries = library_path(
            &build,
            &scratch.join("target"),
            &platform::artifact::target_library_dir(&self.pin, receipt::grant::BOOTSTRAP_TARGET),
            std::env::var_os(platform::artifact::DYNAMIC_LIBRARY_PATH_VARIABLE).as_deref(),
        )?;
        let libraries = platform::artifact::dynamic_library_search_path(&libraries)
            .map_err(|error| Failure::tool(format!("library path: {error}")))?;
        for executable in build.executables.iter().filter(|found| found.test) {
            self.execute(package, &build, executable, &libraries, &mut run.tests)?;
        }
        run.tests
            .sort_by(|a, b| (&a.target, &a.name).cmp(&(&b.target, &b.name)));
        Ok(run)
    }

    fn execute(
        &self,
        package: &Package,
        build: &Build,
        executable: &Executable,
        libraries: &std::ffi::OsStr,
        tests: &mut Vec<TestRun>,
    ) -> Result<(), Failure> {
        let own = package.own_harnesses();
        let mut env = package.test_env(build, executable);
        env.push((
            "CARGO".to_owned(),
            platform::artifact::toolchain_executable(&self.pin, "cargo")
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
        let target = &executable.target;
        if own.contains(&(table(executable), target.name.clone())) {
            tests.push(whole(executable, &mut launch())?);
        } else {
            listed(executable, &launch, tests)?;
        }
        Ok(())
    }
}

/// A failed build excludes the case, unless Cargo could not work offline.
fn unless_offline(run: CaseRun, stderr: &[u8]) -> Result<CaseRun, Failure> {
    let error = String::from_utf8_lossy(stderr);
    if OFFLINE_FAILURES.iter().any(|text| error.contains(text)) {
        return Err(Failure::tool(error.into_owned()));
    }
    Ok(run)
}

pub(crate) fn table(executable: &Executable) -> &'static str {
    match executable.target.table() {
        "bin" => "bin",
        "test" => "test",
        "example" => "example",
        "bench" => "bench",
        _ => "lib",
    }
}

pub(crate) fn label(executable: &Executable) -> String {
    format!("{}/{}", table(executable), executable.target.name)
}

/// A target with its own harness is one test: the target.
pub(super) fn whole(executable: &Executable, command: &mut Command) -> Result<TestRun, Failure> {
    let status = status_code(output(command)?.status);
    let unstable = status != 0 && status_code(output(command)?.status) == 0;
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
    tests: &mut Vec<TestRun>,
) -> Result<(), Failure> {
    let list = output(launch().args(["--list", "--format", "terse"]))?;
    if !list.status.success() {
        return Err(Failure::tool(format!(
            "{}: --list ended with {}",
            label(executable),
            list.status
        )));
    }
    let stdout = String::from_utf8_lossy(&list.stdout);
    let names: BTreeSet<&str> = listed_tests(&stdout);
    for name in names {
        let ran = output(launch().args(["--exact", name]))?;
        let status = status_code(ran.status);
        let mut outcome = outcome(name, status, &String::from_utf8_lossy(&ran.stdout));
        if status != 0 && output(launch().args(["--exact", name]))?.status.success() {
            outcome = "unstable";
        }
        tests.push(TestRun {
            target: label(executable),
            name: name.to_owned(),
            outcome,
            status,
        });
    }
    Ok(())
}
