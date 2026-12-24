//! The quickstart command runner and outcome comparison.

use std::path::Path;
use std::process::Command;

use super::{QUICKSTART_MARKER, block, first_diff};
use crate::failure::Failure;

/// One quickstart command run: its line, exit code, and combined output.
pub(super) struct QuickRun {
    pub(super) name: String,
    pub(super) code: Option<i32>,
    pub(super) text: String,
}

/// Reads `docs/quickstart.md` and extracts its quickstart commands.
fn quickstart_commands(root: &Path) -> Result<Vec<String>, Failure> {
    let bytes = crate::failure::read(&root.join("docs/quickstart.md"))?;
    let text =
        String::from_utf8(bytes).map_err(|_| Failure::tool("docs/quickstart.md: not UTF-8"))?;
    extract_commands(&text).ok_or_else(|| {
        Failure::finding(format!(
            "missing block {QUICKSTART_MARKER} in docs/quickstart.md"
        ))
    })
}

/// Runs the quickstart block in the project and compares its last command
/// with pinned `cargo test` on the same project.
pub(super) fn quickstart(project: &Path) -> Result<(), Failure> {
    let root = std::env::current_dir().map_err(|error| Failure::tool(error.to_string()))?;
    let crab = root.join("target/debug/crab");
    if !crab.is_file() {
        return Err(Failure::tool("target/debug/crab is missing"));
    }
    let commands = quickstart_commands(&root)?;
    let dir = root.join(project);
    let (runs, elapsed_s) = timed_quickstart(&commands, &crab, &dir, &root)?;
    check_runs(&runs, &run_pinned(&dir)?)?;
    record_quickstart_elapsed(elapsed_s)?;
    Ok(())
}

/// Writes `elapsed_s` as decimal text plus a newline and then the UTC
/// stamp of the run plus a newline to
/// `target/gate/quickstart_elapsed_s.txt`.
fn record_quickstart_elapsed(elapsed_s: f64) -> Result<(), Failure> {
    let dir = Path::new("target/gate");
    std::fs::create_dir_all(dir).map_err(|error| Failure::tool(format!("target/gate: {error}")))?;
    let path = dir.join("quickstart_elapsed_s.txt");
    std::fs::write(&path, format!("{elapsed_s:?}\n{}\n", utc_stamp_now()))
        .map_err(|error| Failure::tool(format!("target/gate/quickstart_elapsed_s.txt: {error}")))?;
    Ok(())
}

/// The current UTC time as `YYYY-MM-DDTHH:MM:SSZ`.
pub(super) fn utc_stamp_now() -> String {
    use std::time::{SystemTime, UNIX_EPOCH};

    let secs = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |duration| duration.as_secs().cast_signed());
    let days = secs.div_euclid(86_400);
    let tod = secs.rem_euclid(86_400);
    let (year, month, day) = civil_from_days(days);
    format!(
        "{year:04}-{month:02}-{day:02}T{:02}:{:02}:{:02}Z",
        tod / 3_600,
        (tod / 60) % 60,
        tod % 60
    )
}

/// The civil `(year, month, day)` for `days` since 1970-01-01.
pub(super) fn civil_from_days(days: i64) -> (i64, u32, u32) {
    let z = days + 719_468;
    let era = z.div_euclid(146_097);
    let doe = z.rem_euclid(146_097);
    let yoe = (doe - doe / 1_460 + doe / 36_524 - doe / 146_096) / 365;
    let y = yoe + era * 400;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let day = u32::try_from(doy - (153 * mp + 2) / 5 + 1).unwrap_or_default();
    let month = u32::try_from(if mp < 10 { mp + 3 } else { mp - 9 }).unwrap_or_default();
    (if month <= 2 { y + 1 } else { y }, month, day)
}

/// Runs each quickstart command in order, timing the whole run.
fn timed_quickstart(
    commands: &[String],
    crab: &Path,
    dir: &Path,
    root: &Path,
) -> Result<(Vec<QuickRun>, f64), Failure> {
    use std::time::Instant;

    let mut runs = Vec::new();
    let start = Instant::now();
    for line in commands {
        runs.push(run_line(line, crab, dir, root)?);
    }
    Ok((runs, start.elapsed().as_secs_f64()))
}

/// The non-empty lines of the fenced block after the quickstart marker.
pub(super) fn extract_commands(text: &str) -> Option<Vec<String>> {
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
    capture(
        line,
        program_path,
        args,
        &Place {
            dir,
            path: Some(path.as_str()),
        },
    )
}

struct Place<'a> {
    dir: &'a Path,
    path: Option<&'a str>,
}

/// Runs `program` with `args` in `place`, combining stdout and stderr lossily.
fn capture(
    name: &str,
    program: &Path,
    args: &[&str],
    place: &Place<'_>,
) -> Result<QuickRun, Failure> {
    let mut command = Command::new(program);
    command.args(args).current_dir(place.dir);
    if let Some(path) = place.path {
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
    capture("cargo test", &cargo, &["test"], &Place { dir, path: None })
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
pub(super) fn check_runs(runs: &[QuickRun], pinned: &QuickRun) -> Result<(), Failure> {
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
