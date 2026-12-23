//! `gate docs`: the generated blocks equal the executable output.

use std::fs;
use std::os::unix::fs::{PermissionsExt, symlink};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::{SystemTime, UNIX_EPOCH};

use crate::failure::Failure;

const TOOLCHAIN: &str = "toolchains/1.100.1-x86_64-unknown-linux-gnu";
const HELP_MARKER: &str = "<!-- crab --help -->";
const DOCTOR_MARKER: &str = "<!-- crab doctor -->";
const QUICKSTART_MARKER: &str = "<!-- quickstart -->";

/// Runs `docs_match_executable` against the built `crab` in the tree root.
pub(crate) fn command(args: &[String]) -> Result<(), Failure> {
    match args {
        [flag, project] if flag == "--quickstart" => return quickstart(Path::new(project)),
        [] => {}
        _ => return Err(Failure::tool("usage: gate docs [--quickstart <project>]")),
    }
    let root = std::env::current_dir().map_err(|error| Failure::tool(error.to_string()))?;
    let crab = root.join("target/debug/crab");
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

/// The pin below `$RUSTUP_HOME`, else below `$HOME/.rustup`.
fn pin_directory() -> Result<PathBuf, Failure> {
    let rustup = match std::env::var_os("RUSTUP_HOME") {
        Some(value) if !value.is_empty() => PathBuf::from(value),
        _ => {
            let home = std::env::var_os("HOME").filter(|value| !value.is_empty());
            let Some(home) = home else {
                return Err(Failure::tool("HOME is unset"));
            };
            PathBuf::from(home).join(".rustup")
        }
    };
    let path = rustup.join(TOOLCHAIN);
    Ok(fs::canonicalize(path.clone()).unwrap_or(path))
}

/// Creates the private fixture tree; the caller removes `env.root`.
fn fixture_env(repo: &Path) -> Result<FixtureEnv, Failure> {
    let stamp = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_err(|error| Failure::tool(error.to_string()))?
        .as_nanos();
    let root = std::env::temp_dir().join(format!("crabinary-docs-{}-{stamp}", std::process::id()));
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
    let _ = fs::set_permissions(&env.root, fs::Permissions::from_mode(0o700));
    for dir in [&env.home, &env.state, &env.cache, &env.store] {
        create(dir)?;
    }
    let toolchains = env.rustup.join("toolchains");
    create(&toolchains)?;
    let link = toolchains.join("1.100.1-x86_64-unknown-linux-gnu");
    symlink(pin_directory()?, &link).map_err(|error| Failure::at(&link, error.to_string()))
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

/// One quickstart command run: its line, exit code, and combined output.
struct QuickRun {
    name: String,
    code: Option<i32>,
    text: String,
}

/// Runs the quickstart block in the project and compares its last command
/// with pinned `cargo test` on the same project.
fn quickstart(project: &Path) -> Result<(), Failure> {
    let root = std::env::current_dir().map_err(|error| Failure::tool(error.to_string()))?;
    let crab = root.join("target/debug/crab");
    if !crab.is_file() {
        return Err(Failure::tool("target/debug/crab is missing"));
    }
    let bytes = crate::failure::read(&root.join("docs/quickstart.md"))?;
    let text =
        String::from_utf8(bytes).map_err(|_| Failure::tool("docs/quickstart.md: not UTF-8"))?;
    let commands = extract_commands(&text).ok_or_else(|| {
        Failure::finding(format!(
            "missing block {QUICKSTART_MARKER} in docs/quickstart.md"
        ))
    })?;
    let dir = root.join(project);
    let mut runs = Vec::new();
    for line in &commands {
        runs.push(run_line(line, &crab, &dir, &root)?);
    }
    check_runs(&runs, &run_pinned(&dir)?)
}

/// The non-empty lines of the fenced block after the quickstart marker.
fn extract_commands(text: &str) -> Option<Vec<String>> {
    Some(
        block(text, QUICKSTART_MARKER)?
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect(),
    )
}

/// Runs one quickstart line in the project with `target/debug` first on PATH.
fn run_line(line: &str, crab: &Path, dir: &Path, root: &Path) -> Result<QuickRun, Failure> {
    let words: Vec<&str> = line.split_whitespace().collect();
    let Some((program, args)) = words.split_first() else {
        return Err(Failure::finding(format!(
            "empty quickstart command: {line:?}"
        )));
    };
    let program_path: &Path = if *program == "crab" {
        crab
    } else {
        Path::new(program)
    };
    let debug = root.join("target/debug");
    let path = match std::env::var_os("PATH") {
        Some(old) => format!("{}:{}", debug.display(), old.to_string_lossy()),
        None => debug.display().to_string(),
    };
    capture(line, program_path, args, dir, Some(&path))
}

/// Runs `program` with `args` in `dir`, combining stdout and stderr lossily.
fn capture(
    name: &str,
    program: &Path,
    args: &[&str],
    dir: &Path,
    path: Option<&str>,
) -> Result<QuickRun, Failure> {
    let mut command = Command::new(program);
    command.args(args).current_dir(dir);
    if let Some(path) = path {
        command.env("PATH", path);
    }
    let output = command
        .output()
        .map_err(|error| Failure::tool(format!("{name}: {error}")))?;
    Ok(QuickRun {
        name: name.to_string(),
        code: output.status.code(),
        text: format!(
            "{}{}",
            String::from_utf8_lossy(&output.stdout),
            String::from_utf8_lossy(&output.stderr)
        ),
    })
}

/// Runs pinned `cargo test` in the project.
fn run_pinned(dir: &Path) -> Result<QuickRun, Failure> {
    let cargo = crate::pin::toolchain()?.join("bin/cargo");
    capture("cargo test", &cargo, &["test"], dir, None)
}

/// The test-outcome lines of one run, with summary finish times cut.
fn outcomes(text: &str) -> Vec<String> {
    text.lines()
        .map(str::trim)
        .filter_map(|line| {
            if line.starts_with("test result:")
                || (line.starts_with("test ") && line.contains(" ... "))
                || (line.starts_with("running ") && line.contains(" test"))
            {
                Some(
                    line.split(" finished in")
                        .next()
                        .unwrap_or(line)
                        .to_string(),
                )
            } else {
                None
            }
        })
        .collect()
}

/// Requires each earlier run to exit 0 and the last run to match the pinned
/// run in exit code and test outcomes.
fn check_runs(runs: &[QuickRun], pinned: &QuickRun) -> Result<(), Failure> {
    let Some(last) = runs.last() else {
        return Err(Failure::finding("quickstart block is empty"));
    };
    for run in &runs[..runs.len() - 1] {
        if run.code != Some(0) {
            return Err(Failure::finding(format!(
                "quickstart command {} failed with status {:?}",
                run.name, run.code
            )));
        }
    }
    let want = outcomes(&pinned.text);
    let got = outcomes(&last.text);
    if last.code == pinned.code && got == want {
        return Ok(());
    }
    let (line, expected, found) = first_diff(
        &want.iter().fold(String::new(), |mut text, line| {
            text.push_str(line);
            text.push('\n');
            text
        }),
        &got.iter().fold(String::new(), |mut text, line| {
            text.push_str(line);
            text.push('\n');
            text
        }),
    );
    Err(Failure::finding(format!(
        "quickstart last command {} differs from pinned cargo test at outcome line {line}: status expected {:?}, found {:?}; expected {expected:?}, found {found:?}",
        last.name, pinned.code, last.code
    )))
}

#[cfg(test)]
mod tests;
