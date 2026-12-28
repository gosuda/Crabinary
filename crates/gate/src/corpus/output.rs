//! The records that pinned Cargo and libtest print.

use std::collections::BTreeSet;
use std::path::PathBuf;

use serde::Deserialize;

use crate::failure::Failure;

#[derive(Clone, Debug, Deserialize)]
pub(crate) struct Target {
    pub(crate) name: String,
    pub(crate) kind: Vec<String>,
    #[serde(default)]
    pub(crate) crate_types: Vec<String>,
}

impl Target {
    /// The manifest table that declares the target.
    pub(crate) fn table(&self) -> &str {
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
    #[serde(default)]
    manifest_path: String,
    target: Option<Target>,
    profile: Option<Profile>,
    executable: Option<String>,
    #[serde(default)]
    filenames: Vec<String>,
    #[serde(default)]
    env: Vec<(String, String)>,
    #[serde(default)]
    linked_paths: Vec<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Artifact {
    pub(crate) manifest_path: String,
    pub(crate) target: Target,
    pub(crate) filenames: Vec<String>,
    pub(crate) executable: Option<String>,
}

#[derive(Clone, Debug)]
pub(crate) struct Executable {
    pub(crate) package_id: String,
    pub(crate) target: Target,
    pub(crate) path: String,
    pub(crate) test: bool,
}

#[derive(Clone, Debug)]
pub(crate) struct Script {
    pub(crate) package_id: String,
    pub(crate) env: Vec<(String, String)>,
    pub(crate) linked_paths: Vec<String>,
}

#[derive(Clone, Debug, Default)]
pub(crate) struct Build {
    pub(crate) artifacts: Vec<Artifact>,
    pub(crate) executables: Vec<Executable>,
    pub(crate) scripts: Vec<Script>,
    /// Reported files of Rust `dylib` units.
    pub(crate) dylib_files: BTreeSet<PathBuf>,
}

impl Build {
    /// Reads the output of `cargo --message-format=json`.
    pub(crate) fn parse(stdout: &str) -> Result<Build, Failure> {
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
        self.artifacts.push(Artifact {
            manifest_path: line.manifest_path,
            target: target.clone(),
            filenames: line.filenames,
            executable: line.executable.clone(),
        });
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
pub(crate) fn listed_tests(stdout: &str) -> BTreeSet<&str> {
    stdout
        .lines()
        .filter_map(|line| {
            line.strip_suffix(": test")
                .or_else(|| line.strip_suffix(": bench"))
        })
        .collect()
}

/// The outcome of one test run alone with `--exact`.
pub(crate) fn outcome(name: &str, status: i32, stdout: &str) -> &'static str {
    let ignored = format!("test {name} ... ignored");
    if status != 0 {
        "failed"
    } else if stdout.lines().any(|line| line.starts_with(&ignored)) {
        "ignored"
    } else {
        "passed"
    }
}
