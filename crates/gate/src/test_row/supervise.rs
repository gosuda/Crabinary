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

use platform::process::{Process as HostProcess, ProcessId, StartToken, UnitId, UserId};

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
    std::fs::create_dir(&run_dir).map_err(|error| Failure::at(&run_dir, error))?;
    let mut command = launch_command(exe, args, launch, &run_dir)?;
    let mut child = command
        .spawn()
        .map_err(|error| Failure::at(Path::new(command.get_program()), error))?;
    let stdout = take_pipe(child.stdout.take());
    let stderr = take_pipe(child.stderr.take());
    let (status, mut recorded) = wait_child(&mut child)?;
    let own_user = platform::process::current_user().map_err(|_| tool())?;
    let left = reap_survivors(&run_dir, &mut recorded, own_user.as_ref())?;
    let result = Run {
        status,
        stdout: join_pipe(stdout),
        stderr: join_pipe(stderr),
        left,
    };
    let _ = std::fs::remove_dir_all(&run_dir);
    Ok(result)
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
}

fn wait_child(child: &mut Child) -> Result<(ExitStatus, Recorded), Failure> {
    let leader = child.id();
    let mut recorded = Recorded::new(leader);
    let mut last_scan = Instant::now();
    record_scan(leader, &mut recorded)?;
    loop {
        if let Some(status) = child.try_wait().map_err(|_| tool())? {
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
    let table = platform::process::ancestry().map_err(|_| tool())?;
    record(Some(leader), &table, recorded);
    Ok(())
}

/// The initial leader seeds the search only until reaped. Later snapshots start
/// from surviving identities and units whose leader has not been replaced.
pub(super) fn record(
    leader: Option<ProcessId>,
    table: &BTreeMap<ProcessId, HostProcess>,
    recorded: &mut Recorded,
) {
    let live: BTreeSet<_> = table.values().map(|proc| proc.unit).collect();
    recorded.groups.retain(|group| {
        let reused = recorded
            .pids
            .get(group)
            .is_some_and(|start| table.get(group).is_some_and(|proc| proc.start != *start));
        live.contains(group) && !reused
    });
    for pid in reached_set(leader, table, recorded) {
        let proc = &table[&pid];
        if proc.unit == pid {
            recorded.groups.insert(pid);
        }
        recorded.pids.insert(pid, proc.start);
    }
}

fn process_edges(table: &BTreeMap<ProcessId, HostProcess>) -> BTreeMap<ProcessId, Vec<ProcessId>> {
    let mut edges: BTreeMap<ProcessId, Vec<ProcessId>> = BTreeMap::new();
    for (&pid, proc) in table {
        edges.entry(proc.parent).or_default().push(pid);
        let group = proc.unit;
        if group != pid
            && group != proc.parent
            && table.get(&group).is_some_and(|p| p.unit == group)
        {
            edges.entry(group).or_default().push(pid);
        }
    }
    edges
}

fn reached_set(
    leader: Option<ProcessId>,
    table: &BTreeMap<ProcessId, HostProcess>,
    recorded: &Recorded,
) -> BTreeSet<ProcessId> {
    let mut stack: Vec<_> = table
        .iter()
        .filter_map(|(&pid, proc)| {
            let owned = match recorded.pids.get(&pid) {
                Some(start) => *start == proc.start,
                None => leader == Some(pid),
            };
            (owned || recorded.groups.contains(&proc.unit)).then_some(pid)
        })
        .collect();
    let mut seen = BTreeSet::new();
    if stack.is_empty() {
        return seen;
    }
    let edges = process_edges(table);
    while let Some(pid) = stack.pop() {
        if !seen.insert(pid) {
            continue;
        }
        if let Some(related) = edges.get(&pid) {
            stack.extend(related.iter().copied());
        }
    }
    seen
}

/// Waits for the processes of the run to end, then kills each one left.
/// Returns every process that needed a kill.
fn reap_survivors(
    run_dir: &Path,
    recorded: &mut Recorded,
    own_user: Option<&UserId>,
) -> Result<Vec<ProcessId>, Failure> {
    let deadline = Instant::now() + SURVIVOR_DEADLINE;
    let mut scan = || {
        let table = platform::process::table().map_err(|_| tool())?;
        find_survivors_in(run_dir, recorded, &table, own_user)
    };
    let mut found = scan()?;
    while !found.is_empty() && Instant::now() < deadline {
        std::thread::sleep(POLL_INTERVAL * 2);
        found = scan()?;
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
        found = scan()?;
    }
    Ok(left.into_iter().collect())
}

pub(super) fn find_survivors_in(
    run_dir: &Path,
    recorded: &mut Recorded,
    table: &BTreeMap<ProcessId, HostProcess>,
    own_user: Option<&UserId>,
) -> Result<BTreeMap<ProcessId, StartToken>, Failure> {
    let own = own_user.ok_or_else(tool)?;
    record(None, table, recorded);
    let mut found = BTreeMap::new();
    for (&pid, proc) in table {
        let known = recorded.pids.get(&pid) == Some(&proc.start);
        let in_run = proc.user.as_ref() == Some(own)
            && platform::process::touches_path(pid, run_dir).map_err(|_| tool())?;
        if known || in_run {
            found.insert(pid, proc.start);
        }
    }
    Ok(found)
}
