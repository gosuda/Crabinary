//! `gate docs`: the generated blocks equal the executable output.

use std::fs;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use self::quickstart::quickstart;
use crate::failure::Failure;

const HELP_MARKER: &str = "<!-- crab --help -->";
const DOCTOR_MARKER: &str = "<!-- crab doctor -->";
const QUICKSTART_MARKER: &str = "<!-- quickstart -->";

mod quickstart;

/// Runs `docs_match_executable` against the built `crab` in the tree root.
pub(crate) fn command(args: &[String]) -> Result<(), Failure> {
    match args {
        [flag, project] if flag == "--quickstart" => return quickstart(Path::new(project)),
        [] => {}
        _ => return Err(Failure::tool("usage: gate docs [--quickstart <project>]")),
    }
    let root =
        platform::process::working_directory().map_err(|error| Failure::tool(error.to_string()))?;
    let crab = root
        .join("target/debug")
        .join(platform::artifact::executable_name("crab"));
    if !crab.is_file() {
        return Err(Failure::tool("target/debug/crab is missing"));
    }
    let help = run_text(&crab, &["--help"], None)?;
    let doctor = doctor_fixture(&root, &crab)?;
    compare(root.join("docs/reference.md").as_path(), HELP_MARKER, &help)?;
    compare(
        root.join("docs/reference.md").as_path(),
        DOCTOR_MARKER,
        &doctor,
    )?;
    compare(root.join("README.md").as_path(), DOCTOR_MARKER, &doctor)
}

/// The fenced block after `marker`, or a finding that names the block.
fn compare(path: &Path, marker: &str, expected: &str) -> Result<(), Failure> {
    let bytes = crate::failure::read(path)?;
    let text = String::from_utf8(bytes)
        .map_err(|_| Failure::tool(format!("{}: not UTF-8", path.display())))?;
    let Some(block) = block(&text, marker) else {
        return Err(Failure::finding(format!(
            "missing block {marker} in {}",
            path.display()
        )));
    };
    if block == expected {
        return Ok(());
    }
    let (line, want, got) = first_diff(expected, &block);
    Err(Failure::finding(format!(
        "block {marker} in {} differs at line {line}: expected {want:?}, found {got:?}",
        path.display()
    )))
}

/// The content of the fenced block directly after the marker line.
fn block(text: &str, marker: &str) -> Option<String> {
    let mut lines = text.lines();
    lines.find(|line| *line == marker)?;
    if !lines.next()?.starts_with("```") {
        return None;
    }
    let mut out = String::new();
    for line in lines {
        if line == "```" {
            return Some(out);
        }
        out.push_str(line);
        out.push('\n');
    }
    None
}

/// The first differing line: number, expected text, block text.
fn first_diff(expected: &str, found: &str) -> (usize, String, String) {
    let lines = |text: &str| text.lines().map(str::to_owned).collect::<Vec<_>>();
    let want = lines(expected);
    let got = lines(found);
    let stop = want.len().max(got.len());
    for index in 0..stop {
        let left = want.get(index).cloned().unwrap_or_default();
        let right = got.get(index).cloned().unwrap_or_default();
        if left != right {
            return (index + 1, left, right);
        }
    }
    (stop + 1, String::new(), String::new())
}

/// Runs `crab` with no fixture environment and returns its standard output.
fn run_text(program: &Path, args: &[&str], env: Option<&FixtureEnv>) -> Result<String, Failure> {
    let mut command = Command::new(program);
    command.args(args);
    if let Some(env) = env {
        env.apply(&mut command);
        command.current_dir(&env.fixture);
    }
    let output = command
        .output()
        .map_err(|error| Failure::tool(format!("{}: {error}", program.display())))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        Ok(text)
    } else {
        Err(Failure::tool(format!(
            "{} {} failed: {}",
            program.display(),
            args.join(" "),
            text.trim()
        )))
    }
}

/// The environment of one healthy-fixture `doctor` run.
struct FixtureEnv {
    root: PathBuf,
    fixture: PathBuf,
    home: PathBuf,
    state: PathBuf,
    cache: PathBuf,
    store: PathBuf,
    rustup: PathBuf,
}

impl FixtureEnv {
    fn apply(&self, command: &mut Command) {
        command
            .env("PATH", self.fixture.join("bin"))
            .env("HOME", &self.home)
            .env("XDG_STATE_HOME", &self.state)
            .env("XDG_CACHE_HOME", &self.cache)
            .env("CRABINARY_STORE", &self.store)
            .env("RUSTUP_HOME", &self.rustup);
    }

    fn remove(&self) {
        let _ = fs::remove_dir_all(&self.root);
    }
}

fn pin_directory() -> Result<PathBuf, Failure> {
    let path = crate::pin::toolchain()?;
    Ok(fs::canonicalize(&path).unwrap_or(path))
}

/// Creates the private fixture tree; the caller removes `env.root`.
fn fixture_env(repo: &Path) -> Result<FixtureEnv, Failure> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| Failure::tool(error.to_string()))?
        .as_nanos();
    let root = platform::fs::temporary_root()
        .map_err(|error| Failure::tool(format!("temporary root: {error}")))?
        .join(format!(
            "crabinary-docs-{}-{stamp}",
            platform::process::current_process_id()
        ));
    let env = FixtureEnv {
        fixture: repo.join("crates/gate/cases/doctor_healthy"),
        home: root.join("home"),
        state: root.join("state"),
        cache: root.join("cache"),
        store: root.join("store"),
        rustup: root.join("rustup"),
        root,
    };
    create_fixture(&env)?;
    Ok(env)
}

/// Creates the private directories and the pin link.
fn create_fixture(env: &FixtureEnv) -> Result<(), Failure> {
    fn create(dir: &Path) -> Result<(), Failure> {
        fs::create_dir_all(dir).map_err(|error| Failure::at(dir, error.to_string()))
    }

    create(&env.root)?;
    platform::fs::make_directory_private(&env.root)
        .map_err(|error| Failure::at(&env.root, error))?;
    for dir in [&env.home, &env.state, &env.cache, &env.store] {
        create(dir)?;
    }
    let toolchains = env.rustup.join("toolchains");
    create(&toolchains)?;
    let link = toolchains.join(platform::host::pinned_toolchain());
    platform::fs::symlink(&pin_directory()?, &link)
        .map_err(|error| Failure::at(&link, error.to_string()))
}

/// Runs `crab doctor` in the healthy fixture and returns its standard output.
fn doctor_fixture(repo: &Path, crab: &Path) -> Result<String, Failure> {
    let env = fixture_env(repo)?;
    let result = run_doctor(crab, &env);
    env.remove();
    result
}

/// Runs the fixture doctor, keeping a failed run's output in the finding.
fn run_doctor(crab: &Path, env: &FixtureEnv) -> Result<String, Failure> {
    let mut command = Command::new(crab);
    command.arg("doctor").current_dir(&env.fixture);
    env.apply(&mut command);
    let output = command
        .output()
        .map_err(|error| Failure::tool(format!("{}: {error}", crab.display())))?;
    let text = String::from_utf8_lossy(&output.stdout).into_owned();
    if output.status.success() {
        Ok(text)
    } else {
        Err(Failure::finding(format!(
            "doctor fixture failed ({}):\n{text}",
            output.status
        )))
    }
}

#[cfg(test)]
mod tests;
