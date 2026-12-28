//! Host process inspection, isolation, termination, descriptor-path and execution primitives.

use std::collections::BTreeMap;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

mod deadline;
mod descriptor;
mod exit;
mod identity;
mod tls;
mod working_directory;

pub use deadline::command_with_deadline;
pub use descriptor::{descriptor_path, process_descriptor_path, set_command_arg0};
pub use exit::{ExitKind, exit_code, exit_kind};
pub use identity::current_process_id;
pub use tls::{configure_glibc_optional_static_tls, glibc_optional_static_tls_reexec_required};
pub use working_directory::working_directory;

/// A host process identifier.
pub type ProcessId = u32;
/// The identifier of the isolation unit that a host gives a process tree.
pub type UnitId = u32;
/// A host start token that distinguishes reuse of one process identifier.
pub type StartToken = u64;

/// A host user identity. Values are comparable only within one host.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UserId(u32);

/// The host facts of one process.
#[derive(Debug, Clone)]
pub struct Process {
    /// The parent process identifier, or zero when the host reports none.
    pub parent: ProcessId,
    /// The isolation unit of the process.
    pub unit: UnitId,
    /// The start token of the process.
    pub start: StartToken,
    /// The user that owns the process, when the host exposes it.
    pub user: Option<UserId>,
}

/// The executable running this process.
///
/// # Errors
///
/// Returns the host error that prevented the lookup.
pub fn current_executable() -> io::Result<PathBuf> {
    std::env::current_exe()
}

#[cfg(unix)]
/// Places the child of `command` in a new process group.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no process-isolation implementation.
pub fn isolate_child(command: &mut Command) -> io::Result<()> {
    use std::os::unix::process::CommandExt as _;

    command.process_group(0);
    Ok(())
}

#[cfg(not(unix))]
/// Places the child of `command` in a new host isolation unit.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no process-isolation implementation.
pub fn isolate_child(command: &mut Command) -> io::Result<()> {
    let _ = command;
    Err(unsupported())
}

#[cfg(unix)]
/// The executable that runs a wrapped command without changing its arguments.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no transparent command wrapper.
pub fn transparent_wrapper() -> io::Result<PathBuf> {
    Ok(PathBuf::from("/usr/bin/env"))
}

#[cfg(not(unix))]
/// The executable that runs a wrapped command without changing its arguments.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no transparent command wrapper.
pub fn transparent_wrapper() -> io::Result<PathBuf> {
    Err(unsupported())
}

/// Scans the live host processes.
///
/// A host without an implementation reports `Unsupported`. Individual entries
/// that vanish or cannot be parsed during the scan are absent from the table.
///
/// # Errors
///
/// Returns the host error that prevented the scan.
pub fn table() -> io::Result<BTreeMap<ProcessId, Process>> {
    process_table()
}

#[cfg(target_os = "linux")]
fn process_table() -> io::Result<BTreeMap<ProcessId, Process>> {
    let entries = std::fs::read_dir("/proc")?;
    let mut table = BTreeMap::new();
    for entry in entries {
        let entry = entry?;
        let Some(pid) = entry.file_name().to_string_lossy().parse::<u32>().ok() else {
            continue;
        };
        if let Some(process) = read_process(pid, &entry.path()) {
            table.insert(pid, process);
        }
    }
    Ok(table)
}

#[cfg(not(target_os = "linux"))]
fn process_table() -> io::Result<BTreeMap<ProcessId, Process>> {
    Err(unsupported())
}

#[cfg(target_os = "linux")]
/// The start token of `process`, or `None` when it is not readable.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no process-inspection implementation.
pub fn start_token(process: ProcessId) -> io::Result<Option<StartToken>> {
    Ok(read_process(process, &process_dir(process)).map(|found| found.start))
}

#[cfg(not(target_os = "linux"))]
/// The start token of `process`, or `None` when it is not readable.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no process-inspection implementation.
pub fn start_token(process: ProcessId) -> io::Result<Option<StartToken>> {
    let _ = process;
    Err(unsupported())
}

#[cfg(target_os = "linux")]
/// The identity of the user running this process, when the host exposes it.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no user-identity implementation.
pub fn current_user() -> io::Result<Option<UserId>> {
    Ok(read_user(Path::new("/proc/self")))
}

#[cfg(not(target_os = "linux"))]
/// The identity of the user running this process, when the host exposes it.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no user-identity implementation.
pub fn current_user() -> io::Result<Option<UserId>> {
    Err(unsupported())
}

#[cfg(target_os = "linux")]
/// Whether `process` has `path` as its working directory or in an environment
/// path value. Environment matching requires a path-component boundary.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no process-inspection implementation.
pub fn touches_path(process: ProcessId, path: &Path) -> io::Result<bool> {
    let dir = process_dir(process);
    if let Ok(cwd) = std::fs::read_link(dir.join("cwd"))
        && (cwd == path || cwd.starts_with(path))
    {
        return Ok(true);
    }
    let bytes = path.as_os_str().as_encoded_bytes();
    Ok(match std::fs::read(dir.join("environ")) {
        Ok(environment) => path_in_environment(&environment, bytes),
        Err(_) => false,
    })
}

#[cfg(not(target_os = "linux"))]
/// Whether `process` has `path` as its working directory or in an environment
/// path value. Environment matching requires a path-component boundary.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no process-inspection implementation.
pub fn touches_path(process: ProcessId, path: &Path) -> io::Result<bool> {
    let _ = (process, path);
    Err(unsupported())
}

#[cfg(target_os = "linux")]
/// Terminates `process` only while its start token is still `start`.
///
/// Failure to send the host termination request is ignored after the identity
/// check, matching the best-effort cleanup contract of the caller.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no process-termination implementation.
pub fn terminate_if_current(process: ProcessId, start: StartToken) -> io::Result<()> {
    if process != 0 && start_token(process)? == Some(start) {
        let _ = Command::new("sh")
            .args(["-c", "kill -KILL \"$1\"", "sh", &process.to_string()])
            .status();
    }
    Ok(())
}

#[cfg(not(target_os = "linux"))]
/// Terminates `process` only while its start token is still `start`.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no process-termination implementation.
pub fn terminate_if_current(process: ProcessId, start: StartToken) -> io::Result<()> {
    let _ = (process, start);
    Err(unsupported())
}

#[cfg(target_os = "linux")]
fn process_dir(process: ProcessId) -> PathBuf {
    PathBuf::from(format!("/proc/{process}"))
}

#[cfg(target_os = "linux")]
fn read_process(process: ProcessId, dir: &Path) -> Option<Process> {
    let _ = process;
    let stat = std::fs::read_to_string(dir.join("stat")).ok()?;
    let close = stat.rfind(')')?;
    let fields: Vec<&str> = stat[close + 2..].split_whitespace().collect();
    if fields.len() < 20 || matches!(fields[0], "Z" | "X" | "x") {
        return None;
    }
    Some(Process {
        parent: fields[1].parse().ok()?,
        unit: fields[2].parse().ok()?,
        start: fields[19].parse().ok()?,
        user: read_user(dir),
    })
}

#[cfg(target_os = "linux")]
fn read_user(dir: &Path) -> Option<UserId> {
    let status = std::fs::read_to_string(dir.join("status")).ok()?;
    status.lines().find_map(|line| {
        line.strip_prefix("Uid:")
            .and_then(|rest| rest.split_whitespace().next())
            .and_then(|uid| uid.parse().ok())
            .map(UserId)
    })
}

#[cfg(target_os = "linux")]
fn path_in_environment(environment: &[u8], path: &[u8]) -> bool {
    if path.is_empty() {
        return false;
    }
    environment.split(|byte| *byte == 0).any(|entry| {
        let Some(eq) = entry.iter().position(|byte| *byte == b'=') else {
            return false;
        };
        let value = &entry[eq + 1..];
        value == path
            || (value.len() > path.len()
                && &value[..path.len()] == path
                && value[path.len()] == b'/')
    })
}

#[cfg(any(not(unix), not(target_os = "linux")))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "host process primitive is not implemented",
    )
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn the_current_executable_is_the_process_executable() {
        check_the_current_executable_is_the_process_executable();
    }

    #[cfg(target_os = "linux")]
    fn check_the_current_executable_is_the_process_executable() {
        let expected = std::fs::read_link("/proc/self/exe").unwrap();
        assert_eq!(current_executable().unwrap(), expected);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_run_dir_match_requires_a_path_boundary() {
        check_run_dir_match_requires_a_path_boundary();
    }

    #[cfg(target_os = "linux")]
    fn check_run_dir_match_requires_a_path_boundary() {
        let run_dir = b"/tmp/gate-run-1";
        assert!(path_in_environment(
            b"TMPDIR=/tmp/gate-run-1\0PATH=/bin",
            run_dir
        ));
        assert!(path_in_environment(
            b"TMPDIR=/tmp/gate-run-1/subdir\0",
            run_dir
        ));
        assert!(!path_in_environment(b"TMPDIR=/tmp/gate-run-10\0", run_dir));
        assert!(!path_in_environment(b"TMPDIR=/tmp/gate-run-1x\0", run_dir));
        assert!(!path_in_environment(b"/tmp/gate-run-1=other\0", run_dir));
        assert!(!path_in_environment(
            b"TMPDIR=/tmp/gate-run-1\0PATH=/bin",
            b""
        ));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_transparent_wrapper_executes_the_wrapped_command() {
        check_a_transparent_wrapper_executes_the_wrapped_command();
    }

    #[cfg(target_os = "linux")]
    fn check_a_transparent_wrapper_executes_the_wrapped_command() {
        let wrapper = transparent_wrapper().unwrap();
        let status = Command::new(wrapper)
            .args(["sh", "-c", "exit 42"])
            .status()
            .unwrap();
        assert_eq!(status.code(), Some(42));
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn an_isolated_child_has_its_own_unit_and_this_parent() {
        check_an_isolated_child_has_its_own_unit_and_this_parent();
    }

    #[cfg(target_os = "linux")]
    fn check_an_isolated_child_has_its_own_unit_and_this_parent() {
        let mut command = Command::new("sleep");
        command.arg("60");
        isolate_child(&mut command).unwrap();
        let child = ChildGuard(command.spawn().unwrap());
        let pid = child.0.id();
        let table = table().unwrap();
        let process = table.get(&pid).unwrap();
        assert_eq!(process.parent, std::process::id());
        assert_eq!(process.unit, pid);
        assert_eq!(process.user, current_user().unwrap());
        assert!(process.user.is_some());
    }

    #[cfg(target_os = "linux")]
    struct ChildGuard(std::process::Child);

    #[cfg(target_os = "linux")]
    impl Drop for ChildGuard {
        fn drop(&mut self) {
            let _ = self.0.kill();
            let _ = self.0.wait();
        }
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_process_table_contains_the_current_process() {
        check_the_process_table_contains_the_current_process();
    }

    #[cfg(target_os = "linux")]
    fn check_the_process_table_contains_the_current_process() {
        let pid = std::process::id();
        let found = table().expect("the host process table can be scanned");
        let process = found.get(&pid).expect("the current process is present");
        assert!(process.start > 0);
    }
}
