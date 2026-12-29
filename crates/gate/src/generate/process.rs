//! Child processes of a forced-lane case: one private directory, the status
//! classes of S0 task 9 and the wall time limit.

use std::collections::VecDeque;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Output, Stdio};
use std::sync::Mutex;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::mpsc;
use std::thread::JoinHandle;
use std::time::{Duration, Instant};

use crate::failure::Failure;
use crate::run::{Lane, Outcome, OutcomeKind};
use platform::process::{ExitKind, current_process_id, exit_code, exit_kind};

#[cfg(test)]
mod tests;

const LIMIT: Duration = Duration::from_secs(60);
const POLL: Duration = Duration::from_millis(20);
/// Bounds the wait for pipe readers after the child exits.
const GRACE: Duration = Duration::from_secs(2);

/// A private directory below `TMPDIR` that lives as long as one build. Each
/// directory is unique within the process.
pub(crate) struct Scratch(pub(crate) PathBuf);

impl Drop for Scratch {
    fn drop(&mut self) {
        if let Err(error) = std::fs::remove_dir_all(&self.0) {
            eprintln!("gate: {}: {error}", self.0.display());
        }
    }
}

impl Scratch {
    pub(crate) fn new(tag: &str) -> Result<Scratch, Failure> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let root = platform::fs::temporary_root()
            .map_err(|error| Failure::tool(format!("temporary root: {error}")))?;
        let path = root.join(format!("gate-generated-{}-{tag}-{n}", current_process_id()));
        Self::acquire(path)
    }

    fn acquire(path: PathBuf) -> Result<Scratch, Failure> {
        let parent = path
            .parent()
            .ok_or_else(|| Failure::at(&path, "missing scratch parent"))?;
        let name = path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .ok_or_else(|| Failure::at(&path, "invalid scratch name"))?;
        platform::fs::ContainedDirectory::create_new_private_child(parent, name)
            .map_err(|error| Failure::at(&path, error))?;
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

/// Prepare only the forced compiler child. The oracle and the tested binary
/// must continue to inherit the caller's process environment.
pub(crate) fn configure_candidate(command: &mut Command, lane: &str) {
    command
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_FORCE_LANE", lane)
        .env("CRABINARY_CANDIDATE_FD", "0");
    let configured = command.get_envs().any(|(key, _)| key == "GLIBC_TUNABLES");
    if !configured
        && platform::process::glibc_optional_static_tls_reexec_required()
        && std::env::var_os("GLIBC_TUNABLES").is_none()
    {
        platform::process::configure_glibc_optional_static_tls(command);
    }
}

/// The outcome of a process: a zero status is `ok`, a signal is `timeout`,
/// a nonzero status is `crash`, and status 101 of the compiler role is a
/// capability miss under a forced lane.
pub(crate) fn outcome(status: std::process::ExitStatus, lane: Lane, stdout: String) -> Outcome {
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

/// Polls `child` until it exits or `limit` elapses, returning whether it
/// exited in time.
fn wait_for_exit(child: &mut Child, program: &Path, limit: Duration) -> Result<bool, Failure> {
    let start = Instant::now();
    loop {
        let status = child
            .try_wait()
            .map_err(|error| Failure::at(program, error))?;
        match status {
            Some(_) => return Ok(true),
            None if start.elapsed() >= limit => return Ok(false),
            None => std::thread::sleep(POLL),
        }
    }
}

fn reader(
    pipe: Option<impl Read + Send + 'static>,
    finished: mpsc::Sender<std::io::Result<Vec<u8>>>,
) -> JoinHandle<()> {
    std::thread::spawn(move || {
        let mut captured = Vec::new();
        let result = match pipe {
            Some(mut pipe) => match pipe.read_to_end(&mut captured) {
                Ok(_) => Ok(captured),
                Err(error) => Err(error),
            },
            None => Ok(captured),
        };
        let _ = finished.send(result);
    })
}

/// Only a failed child can be reported without complete output.
fn collected(
    receiver: &mpsc::Receiver<std::io::Result<Vec<u8>>>,
    program: &Path,
    status: ExitStatus,
    stream: &str,
) -> Result<Vec<u8>, Failure> {
    match receiver.recv_timeout(GRACE) {
        Ok(result) => result.map_err(|error| Failure::at(program, error)),
        Err(_) if status.success() => Err(Failure::at(program, format!("incomplete {stream}"))),
        Err(_) => Ok(Vec::new()),
    }
}

/// Starts `command` with `input` on its standard input, or without one, and
/// returns its status, standard output and standard error within `LIMIT`.
pub(crate) fn run(command: &mut Command, input: Option<&[u8]>) -> Result<Output, Failure> {
    run_within(command, input, LIMIT)
}

/// Starts `command` with `input` on its standard input, or without one, and
/// returns its status, standard output and standard error. A process that
/// outlives `limit` is killed. Standard output and standard error are drained
/// on reader threads while waiting, so a chatty child cannot block on a full
/// pipe.
pub(crate) fn run_within(
    command: &mut Command,
    input: Option<&[u8]>,
    limit: Duration,
) -> Result<Output, Failure> {
    let program = command.get_program().to_owned();
    let program = Path::new(&program);
    let mut child = spawn_child(command, input, program)?;
    let (stdout_finished, stdout_receiver) = mpsc::channel();
    let (stderr_finished, stderr_receiver) = mpsc::channel();
    let _stdout_reader = reader(child.stdout.take(), stdout_finished);
    let _stderr_reader = reader(child.stderr.take(), stderr_finished);
    let ended = wait_for_exit(&mut child, program, limit)?;
    if !ended {
        child.kill().map_err(|error| Failure::at(program, error))?;
    }
    let status = child.wait().map_err(|error| Failure::at(program, error))?;
    Ok(Output {
        status,
        stdout: collected(&stdout_receiver, program, status, "stdout")?,
        stderr: collected(&stderr_receiver, program, status, "stderr")?,
    })
}

fn drain<T, R>(
    queue: &Mutex<VecDeque<(usize, T)>>,
    work: &(impl Fn(T) -> Result<R, Failure> + Sync),
    found: &Mutex<Vec<(usize, R)>>,
    failed: &Mutex<Vec<(usize, Failure)>>,
) {
    while let Some((index, item)) = with(queue, VecDeque::pop_front) {
        match work(item) {
            Ok(value) => with(found, |found| found.push((index, value))),
            Err(error) => with(failed, |failed| failed.push((index, error))),
        }
    }
}

/// Runs `work` on every item with at most `nproc` workers at a time and
/// returns each result at the position of its item, whatever order the
/// workers end in. A failure of one item never stops the others; after every
/// item ended, the failure of the earliest item is returned.
pub(crate) fn bounded<T, R>(
    items: Vec<T>,
    work: impl Fn(T) -> Result<R, Failure> + Sync,
) -> Result<Vec<R>, Failure>
where
    T: Send,
    R: Send,
{
    let queue = Mutex::new(items.into_iter().enumerate().collect::<VecDeque<_>>());
    let found = Mutex::new(Vec::new());
    let failed = Mutex::new(Vec::new());
    let workers = std::thread::available_parallelism().map_or(1, std::num::NonZeroUsize::get);
    std::thread::scope(|scope| {
        for _ in 0..workers {
            scope.spawn(|| drain(&queue, &work, &found, &failed));
        }
    });
    let mut failed = with(&failed, std::mem::take);
    failed.sort_unstable_by_key(|(index, _)| *index);
    if let Some((_, failure)) = failed.into_iter().next() {
        return Err(failure);
    }
    let mut found = with(&found, std::mem::take);
    found.sort_unstable_by_key(|(index, _)| *index);
    Ok(found.into_iter().map(|(_, value)| value).collect())
}
