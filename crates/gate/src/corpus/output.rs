//! The records that pinned Cargo and libtest print.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::Deserialize;

use crate::failure::Failure;

#[derive(Debug, Deserialize)]
pub(super) struct Target {
    pub(super) name: String,
    pub(super) kind: Vec<String>,
    #[serde(default)]
    pub(super) crate_types: Vec<String>,
}

impl Target {
    /// The manifest table that declares the target.
    pub(super) fn table(&self) -> &str {
        match self.kind.first().map(String::as_str) {
            Some(kind @ ("bin" | "test" | "example" | "bench")) => kind,
            _ => "lib",
        }
    }
}

#[derive(Debug, Deserialize)]
struct Profile {
    test: bool,
}

#[derive(Debug, Deserialize)]
struct Line {
    reason: String,
    #[serde(default)]
    package_id: String,
    target: Option<Target>,
    profile: Option<Profile>,
    executable: Option<String>,
    out_dir: Option<PathBuf>,
    #[serde(default)]
    filenames: Vec<String>,
    #[serde(default)]
    env: Vec<(String, String)>,
    #[serde(default)]
    linked_paths: Vec<String>,
}

#[derive(Debug)]
pub(super) struct Executable {
    pub(super) package_id: String,
    pub(super) target: Target,
    pub(super) path: String,
    pub(super) test: bool,
}

#[derive(Debug)]
pub(super) struct Script {
    pub(super) package_id: String,
    pub(super) out_dir: Option<PathBuf>,
    pub(super) env: Vec<(String, String)>,
    pub(super) linked_paths: Vec<String>,
}

#[derive(Debug, Default)]
pub(super) struct Build {
    pub(super) executables: Vec<Executable>,
    pub(super) scripts: Vec<Script>,
    /// Reported files of Rust `dylib` units.
    pub(super) dylib_files: BTreeSet<PathBuf>,
}

impl Build {
    /// Reads the output of `cargo --message-format=json`.
    pub(super) fn parse(stdout: &str) -> Result<Build, Failure> {
        let mut build = Build::default();
        for text in stdout.lines().filter(|line| line.starts_with('{')) {
            let line: Line = sonic_rs::from_str(text)
                .map_err(|error| Failure::tool(format!("cargo message: {error}")))?;
            build.add(line);
        }
        Ok(build)
    }

    fn add(&mut self, line: Line) {
        match line.reason.as_str() {
            "compiler-artifact" => self.add_artifact(line),
            "build-script-executed" => self.scripts.push(Script {
                out_dir: line.out_dir,
                package_id: line.package_id,
                env: line.env,
                linked_paths: line.linked_paths,
            }),
            _ => {}
        }
    }

    fn add_artifact(&mut self, line: Line) {
        let Some(target) = line.target else {
            return;
        };
        if target.crate_types.iter().any(|kind| kind == "dylib") {
            self.dylib_files
                .extend(line.filenames.iter().map(PathBuf::from));
        }
        if let (Some(profile), Some(path)) = (line.profile, line.executable) {
            self.executables.push(Executable {
                package_id: line.package_id,
                target,
                path,
                test: profile.test,
            });
        }
    }
}

/// The names of `--list --format terse`, sorted.
pub(super) fn listed_tests(stdout: &str) -> BTreeSet<&str> {
    stdout
        .lines()
        .filter_map(|line| {
            line.strip_suffix(": test")
                .or_else(|| line.strip_suffix(": bench"))
        })
        .collect()
}

/// The outcome of one test run alone with `--exact`.
pub(super) fn outcome(name: &str, status: i32, stdout: &str) -> &'static str {
    let ignored = format!("test {name} ... ignored");
    if status != 0 {
        "failed"
    } else if stdout.lines().any(|line| line.starts_with(&ignored)) {
        "ignored"
    } else {
        "passed"
    }
}
