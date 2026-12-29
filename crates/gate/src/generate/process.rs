//! Child processes of a forced-lane case: one private directory, the status
//! classes of S0 task 9 and the wall time limit.

use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::sync::Mutex;
use std::time::{Duration, Instant};

use platform::process::{ExitKind, exit_code, exit_kind};

use crate::failure::Failure;
use crate::run::{Lane, Outcome, OutcomeKind};

const LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(20);

/// A private directory below `TMPDIR` that lives as long as one build.
pub(super) struct Scratch(pub(super) PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

impl Scratch {
    pub(super) fn new(tag: &str) -> Result<Scratch, Failure> {
        let root = platform::fs::temporary_root()
            .map_err(|error| Failure::tool(format!("temporary root: {error}")))?;
        let path = root.join(format!(
            "gate-generated-{}-{tag}",
            platform::process::current_process_id()
        ));
        std::fs::create_dir_all(&path).map_err(|error| Failure::at(&path, error))?;
        Ok(Scratch(path))
    }
}

/// Runs `action` on the value behind `locked`; a thread that panicked while
/// it held the lock leaves a complete value behind.
pub(super) fn with<T, R>(locked: &Mutex<T>, action: impl FnOnce(&mut T) -> R) -> R {
    action(
        &mut locked
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner),
    )
}

/// The outcome of a process: a zero status is `ok`, a signal is `timeout`,
/// a nonzero status is `crash`, and status 101 of the compiler role is a
/// capability miss under a forced lane.
pub(super) fn outcome(status: std::process::ExitStatus, lane: Lane, stdout: String) -> Outcome {
    let kind = match exit_kind(status) {
        ExitKind::Code(0) => OutcomeKind::Ok,
        ExitKind::Code(101) => OutcomeKind::Fallback,
        ExitKind::Code(_) => OutcomeKind::Crash,
        ExitKind::Signal(_) | ExitKind::Unknown => OutcomeKind::Timeout,
    };
    let code = exit_code(status);
    Outcome {
        exit_status: code,
        kind,
        lane,
        panic: None,
        stdout,
    }
}

/// Starts `command` with `input` on its standard input, or without one,
/// configuring its standard output and standard error as pipes.
fn spawn_child(
    command: &mut Command,
    input: Option<&[u8]>,
    program: &Path,
) -> Result<Child, Failure> {
    let feed = input.is_some();
    let mut child = command
        .stdin(if feed { Stdio::piped() } else { Stdio::null() })
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|error| Failure::at(program, error))?;
    if let Some(mut pipe) = child.stdin.take() {
        std::io::Write::write_all(&mut pipe, input.unwrap_or_default())
            .map_err(|error| Failure::at(program, error))?;
    }
    Ok(child)
}

/// Polls `child` until it exits or `LIMIT` elapses, returning whether it
/// exited in time.
fn wait_for_exit(child: &mut Child, program: &Path) -> Result<bool, Failure> {
    let start = Instant::now();
    loop {
        let status = child
            .try_wait()
            .map_err(|error| Failure::at(program, error))?;
        match status {
            Some(_) => return Ok(true),
            None if start.elapsed() >= LIMIT => return Ok(false),
            None => std::thread::sleep(POLL),
        }
    }
}

/// Starts `command` with `input` on its standard input, or without one, and
/// returns its status and standard output. A process that outlives `LIMIT` is
/// killed.
pub(super) fn run(
    command: &mut Command,
    input: Option<&[u8]>,
) -> Result<(std::process::ExitStatus, Vec<u8>), Failure> {
    let program = command.get_program().to_owned();
    let program = Path::new(&program);
    let mut child = spawn_child(command, input, program)?;
    let ended = wait_for_exit(&mut child, program)?;
    if !ended {
        child.kill().map_err(|error| Failure::at(program, error))?;
    }
    let output = child
        .wait_with_output()
        .map_err(|error| Failure::at(program, error))?;
    Ok((output.status, output.stdout))
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::*;

    #[cfg(target_os = "linux")]
    fn shell_status(arguments: &[&str]) -> std::process::ExitStatus {
        Command::new("sh")
            .args(arguments)
            .status()
            .expect("the shell status probe runs")
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_signalled_child_is_a_timeout_outcome() {
        check_a_signalled_child_is_a_timeout_outcome();
    }

    #[cfg(target_os = "linux")]
    fn check_a_signalled_child_is_a_timeout_outcome() {
        let status = shell_status(&["-c", "kill -TERM $$"]);
        let found = outcome(status, Lane::ReferenceCode, String::new());
        assert_eq!(found.kind, OutcomeKind::Timeout);
        assert_eq!(found.exit_status, 143);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn status_101_is_a_capability_fallback_outcome() {
        check_status_101_is_a_capability_fallback_outcome();
    }

    #[cfg(target_os = "linux")]
    fn check_status_101_is_a_capability_fallback_outcome() {
        let status = shell_status(&["-c", "exit 101"]);
        let found = outcome(status, Lane::ReferenceCode, String::new());
        assert_eq!(found.kind, OutcomeKind::Fallback);
        assert_eq!(found.exit_status, 101);
    }
}
