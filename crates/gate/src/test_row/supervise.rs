//! Supervised invocation of test executables.
//!
//! Launches a child process, records its process unit and descendants while it
//! runs, and reports any survivors left behind after it exits. Host process
//! facts and termination primitives live in `platform`; the survivor policy
//! stays here.

use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

use platform::process::{Process as HostProcess, ProcessId, StartToken, UnitId};

use super::Run;
use super::parse::{Executable, tool};
use crate::failure::Failure;

const SCAN_INTERVAL: Duration = Duration::from_millis(100);
const POLL_INTERVAL: Duration = Duration::from_millis(20);
const SURVIVOR_DEADLINE: Duration = Duration::from_secs(10);
const KILL_ROUNDS: u32 = 8;

#[derive(Clone, Copy)]
enum Launch {
    Plain,
    Timed,
}

pub(super) fn invoke_plain(exe: &Executable, args: &[String]) -> Result<Run, Failure> {
    invoke(exe, args, Launch::Plain)
}

pub(super) fn invoke_timed(exe: &Executable, args: &[String]) -> Result<Run, Failure> {
    invoke(exe, args, Launch::Timed)
}

fn invoke(exe: &Executable, args: &[String], launch: Launch) -> Result<Run, Failure> {
    let run_dir = fresh_run_dir()?;
    std::fs::create_dir_all(&run_dir).map_err(|error| Failure::at(&run_dir, error))?;
    let mut command = launch_command(exe, args, launch, &run_dir)?;
    let mut child = command
        .spawn()
        .map_err(|error| Failure::at(Path::new(command.get_program()), error))?;
    let stdout = take_pipe(child.stdout.take());
    let stderr = take_pipe(child.stderr.take());
    let (status, recorded) = wait_child(&mut child)?;
    let left = reap_survivors(&run_dir, &recorded)?;
    let done = Done {
        status,
        stdout: join_pipe(stdout),
        stderr: join_pipe(stderr),
    };
    let _ = std::fs::remove_dir_all(&run_dir);
    Ok(Run {
        status: done.status,
        stdout: done.stdout,
        stderr: done.stderr,
        left,
    })
}

struct Done {
    status: ExitStatus,
    stdout: Vec<u8>,
    stderr: Vec<u8>,
}

fn fresh_run_dir() -> Result<PathBuf, Failure> {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed) + 1;
    let base = platform::fs::temporary_root()
        .map_err(|error| Failure::tool(format!("temporary directory: {error}")))?;
    Ok(base.join(format!(
        "crabinary-test-run-{}-{n}",
        platform::process::current_process_id()
    )))
}

fn take_pipe(
    pipe: Option<impl std::io::Read + Send + 'static>,
) -> Option<std::thread::JoinHandle<Vec<u8>>> {
    pipe.map(|mut pipe| {
        std::thread::spawn(move || {
            let mut bytes = Vec::new();
            let _ = pipe.read_to_end(&mut bytes);
            bytes
        })
    })
}

fn join_pipe(handle: Option<std::thread::JoinHandle<Vec<u8>>>) -> Vec<u8> {
    handle
        .and_then(|handle| handle.join().ok())
        .unwrap_or_default()
}

fn launch_command(
    exe: &Executable,
    args: &[String],
    launch: Launch,
    run_dir: &Path,
) -> Result<Command, Failure> {
    let mut command = match launch {
        Launch::Plain => Command::new(&exe.path),
        Launch::Timed => platform::process::command_with_deadline(exe.path.as_os_str(), 10)
            .map_err(|_| tool())?,
    };
    command
        .args(args)
        .current_dir(exe.manifest_dir())
        .env_remove("CRABINARY_TEST_EXECUTABLE")
        .envs(exe.env.iter().map(|(name, value)| (name, value)))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped());
    platform::fs::set_child_temporary_root(&mut command, run_dir).map_err(|_| tool())?;
    platform::process::isolate_child(&mut command).map_err(|_| tool())?;
    for (name, value) in exe.bin_env() {
        command.env(name, value);
    }
    Ok(command)
}

/// Processes and process units seen to belong to one invocation.
pub(super) struct Recorded {
    pub(super) pids: BTreeMap<ProcessId, StartToken>,
    groups: BTreeSet<UnitId>,
}

impl Recorded {
    pub(super) fn new(leader: ProcessId) -> Self {
        Self {
            pids: BTreeMap::new(),
            groups: BTreeSet::from([leader]),
        }
    }

    fn holds(&self, pid: ProcessId, proc: &HostProcess) -> bool {
        self.pids.get(&pid) == Some(&proc.start)
    }

    /// False once the unit is empty or its id names another process.
    fn group_lives(&self, group: UnitId, table: &BTreeMap<ProcessId, HostProcess>) -> bool {
        let reused = table
            .get(&group)
            .is_some_and(|proc| self.pids.contains_key(&group) && !self.holds(group, proc));
        !reused && table.values().any(|proc| proc.unit == group)
    }
}

fn wait_child(child: &mut Child) -> Result<(ExitStatus, Recorded), Failure> {
    let leader = child.id();
    let mut recorded = Recorded::new(leader);
    let mut last_scan = Instant::now();
    record_scan(leader, &mut recorded)?;
    loop {
        if let Some(status) = child.try_wait().map_err(|_| tool())? {
            record_scan(leader, &mut recorded)?;
            return Ok((status, recorded));
        }
        if last_scan.elapsed() >= SCAN_INTERVAL {
            record_scan(leader, &mut recorded)?;
            last_scan = Instant::now();
        }
        std::thread::sleep(POLL_INTERVAL);
    }
}

fn record_scan(leader: ProcessId, recorded: &mut Recorded) -> Result<(), Failure> {
    let table = platform::process::table().map_err(|_| tool())?;
    record(leader, &table, recorded);
    Ok(())
}

/// Records each descendant of the leader and each member of a recorded unit.
/// A unit is recorded when a recorded process or a descendant leads it.
pub(super) fn record(
    leader: ProcessId,
    table: &BTreeMap<ProcessId, HostProcess>,
    recorded: &mut Recorded,
) {
    let mut groups = std::mem::take(&mut recorded.groups);
    groups.retain(|group| recorded.group_lives(*group, table));
    let led = table.iter().filter(|(pid, proc)| {
        proc.unit == **pid && (recorded.holds(**pid, proc) || reached(**pid, leader, table))
    });
    groups.extend(led.map(|(pid, _)| *pid));
    let members = table
        .iter()
        .filter(|(pid, proc)| groups.contains(&proc.unit) || reached(**pid, leader, table));
    recorded
        .pids
        .extend(members.map(|(pid, proc)| (*pid, proc.start)));
    recorded.groups = groups;
}

fn reached(
    mut pid: ProcessId,
    leader: ProcessId,
    table: &BTreeMap<ProcessId, HostProcess>,
) -> bool {
    for _ in 0..256 {
        if pid == leader {
            return true;
        }
        match table.get(&pid) {
            Some(proc) if pid != 0 => pid = proc.parent,
            _ => return false,
        }
        if pid == 0 {
            return false;
        }
    }
    false
}

/// Waits for the processes of the run to end, then kills each one left.
/// Returns every process that needed a kill.
fn reap_survivors(run_dir: &Path, recorded: &Recorded) -> Result<Vec<ProcessId>, Failure> {
    let deadline = Instant::now() + SURVIVOR_DEADLINE;
    let mut found = find_survivors(run_dir, recorded)?;
    while !found.is_empty() && Instant::now() < deadline {
        std::thread::sleep(POLL_INTERVAL * 2);
        found = find_survivors(run_dir, recorded)?;
    }
    let mut left = BTreeSet::new();
    for _ in 0..KILL_ROUNDS {
        if found.is_empty() {
            break;
        }
        for (pid, start) in found {
            let _ = platform::process::terminate_if_current(pid, start);
            left.insert(pid);
        }
        std::thread::sleep(POLL_INTERVAL * 2);
        found = find_survivors(run_dir, recorded)?;
    }
    Ok(left.into_iter().collect())
}

/// Each live survivor with the start token it had when it was discovered.
fn find_survivors(
    run_dir: &Path,
    recorded: &Recorded,
) -> Result<BTreeMap<ProcessId, StartToken>, Failure> {
    let mut found = recorded_survivors(recorded)?;
    found.extend(path_survivors(run_dir)?);
    Ok(found)
}

fn recorded_survivors(recorded: &Recorded) -> Result<BTreeMap<ProcessId, StartToken>, Failure> {
    let mut found = BTreeMap::new();
    for (pid, start) in &recorded.pids {
        if platform::process::start_token(*pid).map_err(|_| tool())? == Some(*start) {
            found.insert(*pid, *start);
        }
    }
    Ok(found)
}

fn path_survivors(run_dir: &Path) -> Result<BTreeMap<ProcessId, StartToken>, Failure> {
    let own_user = platform::process::current_user().map_err(|_| tool())?;
    let mut found = BTreeMap::new();
    for (pid, proc) in platform::process::table().map_err(|_| tool())? {
        if own_user.is_some() && proc.user != own_user {
            continue;
        }
        if platform::process::touches_path(pid, run_dir).map_err(|_| tool())? {
            found.insert(pid, proc.start);
        }
    }
    Ok(found)
}
