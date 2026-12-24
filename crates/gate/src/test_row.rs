//! `gate test-row`: the supervisor behind the `test` row of `scripts/check`.
//!
//! The row passes the JSON of `cargo test --no-run --message-format=json`
//! on stdin. This module validates the whole stream before starting any
//! test executable, then runs each selected executable under a fresh run
//! directory, and classifies the outcome as pass, `failed`, `unstable`
//! (a pass only on the one rerun) or `infrastructure`.

mod environment;
mod parse;
mod supervise;

use std::collections::BTreeSet;
use std::io::Read;
use std::process::ExitStatus;

use crate::failure::Failure;
use parse::Executable;
use supervise::{invoke_plain, invoke_timed};

const USAGE: &str = "usage: gate test-row";

/// Runs the row: no arguments, the Cargo JSON stream on stdin.
pub(crate) fn command(args: &[String]) -> Result<(), Failure> {
    if !args.is_empty() {
        return Err(Failure::tool(USAGE));
    }
    let mut input = Vec::new();
    std::io::stdin()
        .read_to_end(&mut input)
        .map_err(|_| parse::tool())?;
    run_stream(&input)
}

#[derive(Clone, Copy, PartialEq)]
enum Rank {
    Pass,
    Unstable,
    Failed,
}
fn run_stream(input: &[u8]) -> Result<(), Failure> {
    let mut executables = parse::parse_stream(input)?;
    environment::apply(&mut executables)?;
    let mut rank = Rank::Pass;
    for exe in &executables {
        rank = merge(rank, run_executable(exe)?);
    }
    finish(rank)
}

fn merge(left: Rank, right: Rank) -> Rank {
    match (left, right) {
        (Rank::Failed, _) | (_, Rank::Failed) => Rank::Failed,
        (Rank::Unstable, _) | (_, Rank::Unstable) => Rank::Unstable,
        (Rank::Pass, Rank::Pass) => Rank::Pass,
    }
}

fn finish(rank: Rank) -> Result<(), Failure> {
    match rank {
        Rank::Pass => Ok(()),
        Rank::Unstable => Err(Failure::finding("unstable")),
        Rank::Failed => Err(Failure::finding("failed")),
    }
}

fn run_executable(exe: &Executable) -> Result<Rank, Failure> {
    let list = invoke_plain(exe, &strs(&["--list", "--format", "terse"]))?;
    if !list.left.is_empty() {
        classify_left(exe, &list);
        return Ok(Rank::Failed);
    }
    if !list.status.success() {
        report_failed(exe, &list);
        return Ok(Rank::Failed);
    }
    let names = listed_names(&list.text());
    let props: Vec<String> = names.iter().filter(|n| is_prop(n)).cloned().collect();
    let mut rank = suite(exe, &props)?;
    for name in &props {
        rank = merge(rank, prop_run(exe, name)?);
    }
    Ok(rank)
}

fn strs(words: &[&str]) -> Vec<String> {
    words.iter().copied().map(str::to_owned).collect()
}

fn is_prop(name: &str) -> bool {
    name.rsplit("::")
        .next()
        .is_some_and(|last| last.starts_with("prop_"))
}

fn listed_names(output: &str) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut names = Vec::new();
    for line in output.lines() {
        let Some(name) = listed_name(line) else {
            continue;
        };
        if !seen.insert(name.to_owned()) {
            continue;
        }
        names.push(name.to_owned());
    }
    names
}

fn listed_name(line: &str) -> Option<&str> {
    line.strip_suffix(": test")
        .or_else(|| line.strip_suffix(": bench"))
}

fn suite(exe: &Executable, props: &[String]) -> Result<Rank, Failure> {
    let mut args: Vec<String> = Vec::new();
    if !props.is_empty() {
        args.push("--exact".to_owned());
        for name in props {
            args.push("--skip".to_owned());
            args.push(name.clone());
        }
    }
    let run = invoke_plain(exe, &args)?;
    print_output(&run);
    if !run.left.is_empty() {
        classify_left(exe, &run);
        return Ok(Rank::Failed);
    }
    if run.status.success() {
        return Ok(Rank::Pass);
    }
    let failed = failed_names(&run.text());
    if failed.is_empty() {
        report_failed(exe, &run);
        return Ok(Rank::Failed);
    }
    let mut rank = Rank::Pass;
    for name in &failed {
        rank = merge(rank, rerun(exe, name, invoke_plain)?);
    }
    Ok(rank)
}

fn prop_run(exe: &Executable, name: &str) -> Result<Rank, Failure> {
    let run = invoke_timed(exe, &exact(name))?;
    print_output(&run);
    if !run.left.is_empty() {
        classify_left(exe, &run);
        return Ok(Rank::Failed);
    }
    if run.status.success() {
        return Ok(Rank::Pass);
    }
    let timed_out = run.status.code() == Some(124);
    let named = failed_names(&run.text()).iter().any(|found| found == name);
    if !timed_out && !named {
        report_failed(exe, &run);
        return Ok(Rank::Failed);
    }
    rerun(exe, name, invoke_timed)
}

/// Runs one failed test alone once more and classifies it.
fn rerun(
    exe: &Executable,
    name: &str,
    invoke: fn(&Executable, &[String]) -> Result<Run, Failure>,
) -> Result<Rank, Failure> {
    let run = invoke(exe, &exact(name))?;
    print_output(&run);
    if !run.left.is_empty() {
        classify_left(exe, &run);
        return Ok(Rank::Failed);
    }
    Ok(if run.status.success() {
        eprintln!("unstable: {} {name} rerun passed", exe.path.display());
        Rank::Unstable
    } else {
        Rank::Failed
    })
}

fn exact(name: &str) -> Vec<String> {
    vec!["--exact".to_owned(), name.to_owned()]
}

fn classify_left(exe: &Executable, run: &Run) {
    for pid in &run.left {
        eprintln!("process left after test: {} {pid}", exe.path.display());
    }
}

fn report_failed(exe: &Executable, run: &Run) {
    eprintln!(
        "test executable failed: {} {}",
        exe.path.display(),
        status_text(run.status)
    );
}

fn status_text(status: ExitStatus) -> String {
    match platform::process::exit_kind(status) {
        platform::process::ExitKind::Code(code) => code.to_string(),
        platform::process::ExitKind::Signal(signal) => format!("signal {signal}"),
        platform::process::ExitKind::Unknown => "unknown".to_owned(),
    }
}

/// Names that `--exact` matches: libtest adds ` - should panic` to the line only.
fn failed_names(output: &str) -> Vec<String> {
    let mut names = Vec::new();
    for line in output.lines() {
        if let Some(rest) = line
            .strip_prefix("test ")
            .and_then(|rest| rest.strip_suffix(" ... FAILED"))
        {
            let name = rest.strip_suffix(" - should panic").unwrap_or(rest);
            names.push(name.to_owned());
        }
    }
    names
}

struct Run {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
    left: Vec<u32>,
}

impl Run {
    fn text(&self) -> String {
        String::from_utf8_lossy(&self.stdout).into_owned()
    }
}

fn print_output(run: &Run) {
    use std::io::Write;
    let _ = std::io::stdout().lock().write_all(&run.stdout);
    let _ = std::io::stderr().lock().write_all(&run.stderr);
}

#[cfg(test)]
mod tests;
