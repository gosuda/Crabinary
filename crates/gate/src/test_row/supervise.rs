//! Supervised invocation of test executables, launching a child process and recording
//! its process group and descendants, and reporting any survivors left behind after it exits.

use std::collections::{BTreeMap, BTreeSet};
use std::io::Read as _;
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
    std::fs::create_dir(&run_dir).map_err(|error| Failure::at(&run_dir, error))?;
    let mut command = launch_command(exe, args, launch, &run_dir);
    let mut child = command
        .spawn()
        .map_err(|error| Failure::at(Path::new(command.get_program()), error))?;
    let stdout = take_pipe(child.stdout.take());
    let stderr = take_pipe(child.stderr.take());
    let (status, mut recorded) = wait_child(&mut child)?;
    let left = reap_survivors(&run_dir, &mut recorded)?;
    let result = Run {
        status,
        stdout: join_pipe(stdout),
        stderr: join_pipe(stderr),
        left,
    };
    let _ = std::fs::remove_dir_all(&run_dir);
    Ok(result)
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
}

fn group_reused(group: i32, table: &BTreeMap<i32, Proc>, pids: &BTreeMap<i32, u64>) -> bool {
    pids.get(&group)
        .is_some_and(|start| table.get(&group).is_some_and(|proc| proc.start != *start))
}

fn wait_child(child: &mut Child) -> Result<(ExitStatus, Recorded), Failure> {
    let leader = i32::try_from(child.id()).unwrap_or(i32::MAX);
    let mut recorded = Recorded::new(leader);
    let mut last_scan = Instant::now();
    record_roots(Some(leader), &proc_table()?, &mut recorded);
    loop {
        if let Some(status) = child.try_wait().map_err(|_| tool())? {
            return Ok((status, recorded));
        }
        if last_scan.elapsed() >= SCAN_INTERVAL {
            record_roots(Some(leader), &proc_table()?, &mut recorded);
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
}

pub(super) fn record_post_exit(table: &BTreeMap<i32, Proc>, recorded: &mut Recorded) {
    record_roots(None, table, recorded);
}

pub(super) fn record_roots(
    leader: Option<i32>,
    table: &BTreeMap<i32, Proc>,
    recorded: &mut Recorded,
) {
    let live: BTreeSet<i32> = table.values().map(|proc| proc.pgrp).collect();
    recorded
        .groups
        .retain(|group| live.contains(group) && !group_reused(*group, table, &recorded.pids));
    let reached = reached_set(leader, table, recorded);
    let led = reached
        .iter()
        .copied()
        .filter(|pid| table[pid].pgrp == *pid);
    recorded.groups.extend(led);
    for pid in reached {
        recorded.pids.insert(pid, table[&pid].start);
    }
}

fn process_edges(table: &BTreeMap<i32, Proc>) -> BTreeMap<i32, Vec<i32>> {
    let mut edges: BTreeMap<i32, Vec<i32>> = BTreeMap::new();
    for (&pid, proc) in table {
        edges.entry(proc.ppid).or_default().push(pid);
        let group = proc.pgrp;
        if group != pid && group != proc.ppid && table.get(&group).is_some_and(|p| p.pgrp == group)
        {
            edges.entry(group).or_default().push(pid);
        }
    }
    edges
}

fn reached_set(
    leader: Option<i32>,
    table: &BTreeMap<i32, Proc>,
    recorded: &Recorded,
) -> BTreeSet<i32> {
    let mut stack: Vec<i32> = table
        .iter()
        .filter_map(|(&pid, proc)| {
            let owned = match recorded.pids.get(&pid) {
                Some(start) => *start == proc.start,
                None => leader == Some(pid),
            };
            (owned || recorded.groups.contains(&proc.pgrp)).then_some(pid)
        })
        .collect();
    if stack.is_empty() {
        return BTreeSet::new();
    }
    let edges = process_edges(table);
    let mut seen: BTreeSet<i32> = BTreeSet::new();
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

fn proc_table() -> Result<BTreeMap<i32, Proc>, Failure> {
    let entries = std::fs::read_dir("/proc").map_err(|_| tool())?;
    let mut table = BTreeMap::new();
    let mut bytes = Vec::with_capacity(4096);
    for entry in entries {
        let entry = entry.map_err(|_| tool())?;
        let Some(pid) = parse_pid(&entry) else {
            continue;
        };
        if let Some(proc) = read_proc(&entry.path(), &mut bytes) {
            table.insert(pid, proc);
        }
    }
    Ok(table)
}

fn parse_pid(entry: &std::fs::DirEntry) -> Option<i32> {
    std::str::from_utf8(entry.file_name().as_encoded_bytes())
        .ok()?
        .parse::<i32>()
        .ok()
}

fn read_into(path: &Path, bytes: &mut Vec<u8>) -> Option<()> {
    bytes.clear();
    std::fs::File::open(path).ok()?.read_to_end(bytes).ok()?;
    Some(())
}

fn read_proc(dir: &Path, bytes: &mut Vec<u8>) -> Option<Proc> {
    read_into(&dir.join("stat"), bytes)?;
    parse_stat(bytes)
}

pub(super) fn parse_stat(bytes: &[u8]) -> Option<Proc> {
    let close = bytes.iter().rposition(|byte| *byte == b')')?;
    let mut tokens = bytes[close + 1..]
        .split(u8::is_ascii_whitespace)
        .filter(|token| !token.is_empty());
    let _ = tokens.next()?;
    let ppid: i32 = parse_field(tokens.next()?)?;
    let pgrp: i32 = parse_field(tokens.next()?)?;
    let start: u64 = parse_field(tokens.nth(16)?)?;
    Some(Proc { ppid, pgrp, start })
}

fn parse_field<T: std::str::FromStr>(token: &[u8]) -> Option<T> {
    std::str::from_utf8(token).ok()?.parse().ok()
}

pub(super) fn parse_uid(status: &[u8]) -> Option<u32> {
    let line = status
        .split(|byte| *byte == b'\n')
        .find(|line| line.starts_with(b"Uid:"))?;
    let rest = &line[4..];
    let token = rest
        .split(u8::is_ascii_whitespace)
        .find(|token| !token.is_empty())?;
    parse_field(token)
}

fn uid_of(pid: i32, bytes: &mut Vec<u8>) -> Option<u32> {
    let text = format!("/proc/{pid}/status");
    read_into(Path::new(&text), bytes)?;
    parse_uid(bytes)
}

fn self_uid() -> Option<u32> {
    parse_uid(&std::fs::read("/proc/self/status").ok()?)
}

pub(super) fn start_of(pid: i32) -> Option<u64> {
    let text = format!("/proc/{pid}");
    read_proc(Path::new(&text), &mut Vec::with_capacity(4096)).map(|proc| proc.start)
}

/// Waits for the processes of the run to end, then kills each one left.
/// Returns every process that needed a kill.
fn reap_survivors(run_dir: &Path, recorded: &mut Recorded) -> Result<Vec<i32>, Failure> {
    let deadline = Instant::now() + SURVIVOR_DEADLINE;
    let own_uid = self_uid();
    let mut scan = || {
        let table = proc_table()?;
        find_survivors_in(run_dir, recorded, table, own_uid)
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
            kill_left(pid, start);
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
    table: BTreeMap<i32, Proc>,
    own_uid: Option<u32>,
) -> Result<BTreeMap<i32, u64>, Failure> {
    let own = own_uid.ok_or_else(tool)?;
    record_post_exit(&table, recorded);
    let mut found: BTreeMap<i32, u64> = recorded
        .pids
        .iter()
        .filter(|(pid, start)| table.get(*pid).is_some_and(|proc| proc.start == **start))
        .map(|(pid, start)| (*pid, *start))
        .collect();
    let mut bytes = Vec::with_capacity(4096);
    let others = table.into_iter().filter(|(pid, _)| {
        uid_of(*pid, &mut bytes) == Some(own) && touches_run(*pid, run_dir, &mut bytes)
    });
    found.extend(others.map(|(pid, proc)| (pid, proc.start)));
    Ok(found)
}

fn touches_run(pid: i32, run_dir: &Path, bytes: &mut Vec<u8>) -> bool {
    let text = format!("/proc/{pid}");
    let dir = Path::new(&text);
    if let Ok(cwd) = std::fs::read_link(dir.join("cwd"))
        && (cwd == run_dir || cwd.starts_with(run_dir))
    {
        return true;
    }
    read_into(&dir.join("environ"), bytes).is_some()
        && names_run_dir(bytes, run_dir.as_os_str().as_encoded_bytes())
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
