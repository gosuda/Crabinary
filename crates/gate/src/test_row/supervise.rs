//! Supervised invocation of test executables.
//!
//! Launches a child process, records its process group and descendants
//! while it runs, and reports any survivors left behind after it exits.

use std::collections::{BTreeMap, BTreeSet};
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicU32, Ordering};
use std::time::{Duration, Instant};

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
    let run_dir = fresh_run_dir();
    std::fs::create_dir_all(&run_dir).map_err(|error| Failure::at(&run_dir, error))?;
    let mut command = launch_command(exe, args, launch, &run_dir);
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

fn temp_base() -> PathBuf {
    let dir = std::env::temp_dir();
    if dir.is_absolute() {
        dir
    } else {
        PathBuf::from("/tmp")
    }
}

fn fresh_run_dir() -> PathBuf {
    static NEXT: AtomicU32 = AtomicU32::new(0);
    let n = NEXT.fetch_add(1, Ordering::Relaxed) + 1;
    temp_base().join(format!("crabinary-test-run-{}-{n}", std::process::id()))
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

fn launch_command(exe: &Executable, args: &[String], launch: Launch, run_dir: &Path) -> Command {
    let mut command = match launch {
        Launch::Plain => Command::new(&exe.path),
        Launch::Timed => {
            let mut timed = Command::new("timeout");
            timed.arg("10").arg(&exe.path);
            timed
        }
    };
    command
        .args(args)
        .current_dir(exe.manifest_dir())
        .env_remove("CRABINARY_TEST_EXECUTABLE")
        .envs(exe.env.iter().map(|(name, value)| (name, value)))
        .env("TMPDIR", run_dir)
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::piped())
        .process_group(0);
    for (name, value) in exe.bin_env() {
        command.env(name, value);
    }
    command
}

/// Processes and process groups seen to belong to one invocation.
pub(super) struct Recorded {
    pub(super) pids: BTreeMap<i32, u64>,
    groups: BTreeSet<i32>,
}

impl Recorded {
    pub(super) fn new(leader: i32) -> Self {
        Self {
            pids: BTreeMap::new(),
            groups: BTreeSet::from([leader]),
        }
    }

    fn holds(&self, pid: i32, proc: &Proc) -> bool {
        self.pids.get(&pid) == Some(&proc.start)
    }

    /// False once the group is empty or its id names another process.
    fn group_lives(&self, group: i32, table: &BTreeMap<i32, Proc>) -> bool {
        let reused = table
            .get(&group)
            .is_some_and(|proc| self.pids.contains_key(&group) && !self.holds(group, proc));
        !reused && table.values().any(|proc| proc.pgrp == group)
    }
}

fn wait_child(child: &mut Child) -> Result<(ExitStatus, Recorded), Failure> {
    let leader = i32::try_from(child.id()).unwrap_or(i32::MAX);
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

#[derive(Debug, Clone)]
pub(super) struct Proc {
    pub(super) ppid: i32,
    pub(super) pgrp: i32,
    pub(super) start: u64,
    pub(super) uid: Option<u32>,
}

fn record_scan(leader: i32, recorded: &mut Recorded) -> Result<(), Failure> {
    record(leader, &proc_table()?, recorded);
    Ok(())
}

/// Records each descendant of the leader and each member of a recorded group.
/// A group is recorded when a recorded process or a descendant leads it.
pub(super) fn record(leader: i32, table: &BTreeMap<i32, Proc>, recorded: &mut Recorded) {
    let mut groups = std::mem::take(&mut recorded.groups);
    groups.retain(|group| recorded.group_lives(*group, table));
    let led = table.iter().filter(|(pid, proc)| {
        proc.pgrp == **pid && (recorded.holds(**pid, proc) || reached(**pid, leader, table))
    });
    groups.extend(led.map(|(pid, _)| *pid));
    let members = table
        .iter()
        .filter(|(pid, proc)| groups.contains(&proc.pgrp) || reached(**pid, leader, table));
    recorded
        .pids
        .extend(members.map(|(pid, proc)| (*pid, proc.start)));
    recorded.groups = groups;
}

fn reached(mut pid: i32, leader: i32, table: &BTreeMap<i32, Proc>) -> bool {
    for _ in 0..256 {
        if pid == leader {
            return true;
        }
        match table.get(&pid) {
            Some(proc) if pid != 0 => pid = proc.ppid,
            _ => return false,
        }
        if pid == 0 {
            return false;
        }
    }
    false
}

fn proc_table() -> Result<BTreeMap<i32, Proc>, Failure> {
    let entries = std::fs::read_dir("/proc").map_err(|_| tool())?;
    let mut table = BTreeMap::new();
    for entry in entries {
        let entry = entry.map_err(|_| tool())?;
        let Some(pid) = parse_pid(&entry) else {
            continue;
        };
        if let Some(proc) = read_proc(pid, &entry.path()) {
            table.insert(pid, proc);
        }
    }
    Ok(table)
}

fn parse_pid(entry: &std::fs::DirEntry) -> Option<i32> {
    entry.file_name().to_string_lossy().parse::<i32>().ok()
}

fn read_proc(pid: i32, dir: &Path) -> Option<Proc> {
    let _ = pid;
    let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
    let close = stat.rfind(')')?;
    let fields: Vec<&str> = stat[close + 2..].split_whitespace().collect();
    if fields.len() < 20 {
        return None;
    }
    Some(Proc {
        ppid: fields[1].parse().ok()?,
        pgrp: fields[2].parse().ok()?,
        start: fields[19].parse().ok()?,
        uid: read_uid(dir),
    })
}

fn read_uid(dir: &Path) -> Option<u32> {
    let status = std::fs::read_to_string(dir.join("status")).ok()?;
    status.lines().find_map(|line| {
        line.strip_prefix("Uid:")
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|uid| uid.parse().ok())
    })
}

fn self_uid() -> Option<u32> {
    read_uid(Path::new("/proc/self"))
}

pub(super) fn start_of(pid: i32) -> Option<u64> {
    let text = format!("/proc/{pid}");
    read_proc(pid, Path::new(&text)).map(|proc| proc.start)
}

/// Waits for the processes of the run to end, then kills each one left.
/// Returns every process that needed a kill.
fn reap_survivors(run_dir: &Path, recorded: &Recorded) -> Result<Vec<i32>, Failure> {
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
            kill_left(pid, start);
            left.insert(pid);
        }
        std::thread::sleep(POLL_INTERVAL * 2);
        found = find_survivors(run_dir, recorded)?;
    }
    Ok(left.into_iter().collect())
}

/// Each live survivor with the start time it had when it was discovered.
fn find_survivors(run_dir: &Path, recorded: &Recorded) -> Result<BTreeMap<i32, u64>, Failure> {
    let mut found: BTreeMap<i32, u64> = recorded
        .pids
        .iter()
        .filter(|(pid, start)| start_of(**pid) == Some(**start))
        .map(|(pid, start)| (*pid, *start))
        .collect();
    let own_uid = self_uid();
    let others = proc_table()?
        .into_iter()
        .filter(|(_, proc)| own_uid.is_none() || proc.uid == own_uid)
        .filter(|(pid, _)| touches_run(*pid, run_dir));
    found.extend(others.map(|(pid, proc)| (pid, proc.start)));
    Ok(found)
}

fn touches_run(pid: i32, run_dir: &Path) -> bool {
    let text = format!("/proc/{pid}");
    let dir = Path::new(&text);
    if let Ok(cwd) = std::fs::read_link(dir.join("cwd"))
        && (cwd == run_dir || cwd.starts_with(run_dir))
    {
        return true;
    }
    match std::fs::read(dir.join("environ")) {
        Ok(env) => names_run_dir(&env, run_dir.as_os_str().as_encoded_bytes()),
        Err(_) => false,
    }
}

pub(super) fn names_run_dir(env: &[u8], dir: &[u8]) -> bool {
    if dir.is_empty() {
        return false;
    }
    env.split(|byte| *byte == 0).any(|entry| {
        let Some(eq) = entry.iter().position(|byte| *byte == b'=') else {
            return false;
        };
        let value = &entry[eq + 1..];
        value == dir
            || (value.len() > dir.len() && &value[..dir.len()] == dir && value[dir.len()] == b'/')
    })
}

/// Kills `pid` only while it is still the process that started at `start`.
pub(super) fn kill_left(pid: i32, start: u64) {
    if pid <= 0 || start_of(pid) != Some(start) {
        return;
    }
    let _ = Command::new("sh")
        .args(["-c", "kill -KILL \"$1\"", "sh", &pid.to_string()])
        .status();
}
