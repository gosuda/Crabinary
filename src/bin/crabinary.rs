//! Unified CLI and LSP entrypoint for Crabinary (`SPEC.md` 1.1).

use std::env;
use std::ffi::OsString;
use std::fs::{File, OpenOptions};
use std::io::{Error, ErrorKind};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, ExitCode, ExitStatus, Stdio};
use std::time::Duration;

use crabinary::adapter::{TrustGrant, WorkspaceTrust};
use crabinary::error::CrabinaryError;
use crabinary::execution::{
    CliCommand, CliRequest, capture_link, execute_cli_command, run_coordinator, workspace_root_for,
};
use crabinary::lsp::{WorkerRole, run_lsp_stdio, run_worker};
use rustix::fs::{FlockOperation, OFlags};
use rustix::process::{Pid, Signal, kill_process_group};

fn own_group() -> Option<Pid> {
    let pid = rustix::process::getpid();
    if pid.as_raw_pid() > 1 && rustix::process::getpgrp() == pid {
        Some(pid)
    } else {
        None
    }
}

fn mirror_status(status: ExitStatus) -> i32 {
    if let Some(code) = status.code() {
        return code;
    }
    match status.signal() {
        Some(signal) => 128_i32.saturating_add(signal),
        None => 1,
    }
}

fn terminate_owned_group() -> i32 {
    if let Some(group) = own_group() {
        let _ = kill_process_group(group, Signal::KILL);
    }
    101
}

fn invalid_handback_ticket(path: &Path) -> Error {
    Error::new(
        ErrorKind::InvalidData,
        format!("invalid handback ticket: {}", path.display()),
    )
}

fn verified_handback_ticket(path: &Path) -> std::io::Result<Option<File>> {
    if !path.is_absolute() {
        return Err(invalid_handback_ticket(path));
    }
    let Some(file_name) = path.file_name().and_then(|name| name.to_str()) else {
        return Err(invalid_handback_ticket(path));
    };
    let Some(sequence) = file_name.strip_prefix("borrow-") else {
        return Err(invalid_handback_ticket(path));
    };
    if sequence.is_empty()
        || !sequence.bytes().all(|byte| byte.is_ascii_digit())
        || sequence.parse::<u64>().is_err()
    {
        return Err(invalid_handback_ticket(path));
    }
    let file = match OpenOptions::new()
        .read(true)
        .write(true)
        .custom_flags(OFlags::NOFOLLOW.bits().cast_signed())
        .open(path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error),
    };
    let metadata = file.metadata()?;
    let Some(parent) = path.parent() else {
        return Err(invalid_handback_ticket(path));
    };
    let dir = std::fs::symlink_metadata(parent)?;
    if !dir.is_dir()
        || dir.uid() != rustix::process::geteuid().as_raw()
        || dir.mode() & 0o7777 != 0o700
    {
        return Err(invalid_handback_ticket(path));
    }
    if !metadata.is_file()
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || metadata.mode() & 0o7777 != 0o600
        || metadata.nlink() != 1
    {
        return Err(invalid_handback_ticket(path));
    }
    Ok(Some(file))
}

fn wait_for_handback(parent: Pid, path: Option<&Path>, status: ExitStatus) -> i32 {
    if rustix::process::getppid() != Some(parent) {
        return terminate_owned_group();
    }
    let Some(path) = path else {
        return mirror_status(status);
    };
    let ticket = match verified_handback_ticket(path) {
        Ok(Some(ticket)) => ticket,
        Ok(None) => return mirror_status(status),
        Err(error) => {
            eprintln!("crabinary: build script supervisor: {error}");
            return terminate_owned_group();
        }
    };
    let waiter = match std::thread::Builder::new().spawn(move || -> std::io::Result<()> {
        loop {
            match rustix::fs::flock(&ticket, FlockOperation::LockExclusive) {
                Ok(()) => return Ok(()),
                Err(error) if error == rustix::io::Errno::INTR => {}
                Err(error) => return Err(std::io::Error::from(error)),
            }
        }
    }) {
        Ok(waiter) => waiter,
        Err(error) => {
            eprintln!(
                "crabinary: build script supervisor: spawning handback waiter failed: {error}"
            );
            return terminate_owned_group();
        }
    };
    loop {
        if rustix::process::getppid() != Some(parent) {
            return terminate_owned_group();
        }
        if waiter.is_finished() {
            return match waiter.join() {
                Ok(Ok(())) => mirror_status(status),
                Ok(Err(error)) => {
                    eprintln!(
                        "crabinary: build script supervisor: waiting for handback failed: {error}"
                    );
                    terminate_owned_group()
                }
                Err(_) => {
                    eprintln!("crabinary: build script supervisor: handback waiter panicked");
                    terminate_owned_group()
                }
            };
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn supervise_build_script(args: &[OsString]) -> i32 {
    if args.len() != 2 {
        eprintln!("crabinary: build script supervisor: expected parent pid and script path");
        return 101;
    }
    let Some(parent) = args[0]
        .to_str()
        .and_then(|arg| arg.parse::<i32>().ok())
        .and_then(Pid::from_raw)
    else {
        eprintln!("crabinary: build script supervisor: invalid parent pid");
        return 101;
    };
    if args[1].is_empty() {
        eprintln!("crabinary: build script supervisor: empty script path");
        return 101;
    }
    let script = PathBuf::from(&args[1]);
    if own_group().is_none() {
        eprintln!("crabinary: build script supervisor: not a process-group leader");
        return 101;
    }
    if rustix::process::getppid() != Some(parent) {
        eprintln!("crabinary: build script supervisor: parent changed before spawn");
        return 101;
    }
    let handback = env::var_os("CRABINARY_BORROW_HANDBACK").map(PathBuf::from);
    let mut child = match Command::new(&script)
        .stdin(Stdio::null())
        .stdout(Stdio::inherit())
        .stderr(Stdio::inherit())
        .env_remove("CRABINARY_OBSERVE_FILE")
        .env_remove("CRABINARY_BORROW_HANDBACK")
        .spawn()
    {
        Ok(child) => child,
        Err(error) => {
            eprintln!("crabinary: build script supervisor: spawning build script failed: {error}");
            return 101;
        }
    };
    loop {
        match child.try_wait() {
            Ok(Some(status)) => {
                return if status.success() {
                    wait_for_handback(parent, handback.as_deref(), status)
                } else {
                    mirror_status(status)
                };
            }
            Ok(None) => {
                if rustix::process::getppid() != Some(parent) {
                    eprintln!("crabinary: build script supervisor: parent changed");
                    let _ = child.kill();
                    let _ = child.wait();
                    return terminate_owned_group();
                }
            }
            Err(error) if error.kind() == std::io::ErrorKind::Interrupted => {}
            Err(error) => {
                eprintln!(
                    "crabinary: build script supervisor: waiting for build script failed: {error}"
                );
                let _ = child.kill();
                let _ = child.wait();
                return terminate_owned_group();
            }
        }
        std::thread::sleep(Duration::from_millis(2));
    }
}

fn run() -> Result<i32, CrabinaryError> {
    if env::args_os()
        .nth(1)
        .is_some_and(|arg| arg == "--build-script-supervisor")
    {
        let arguments: Vec<OsString> = env::args_os().skip(2).collect();
        return Ok(supervise_build_script(&arguments));
    }
    if let Some(record) = env::var_os("CRABINARY_LINK_RECORD")
        && env::args_os().next().is_some_and(|p| {
            std::path::Path::new(&p)
                .file_name()
                .is_some_and(|s| s == "cc")
        })
    {
        return capture_link(&PathBuf::from(record));
    }
    let mut args = env::args().skip(1);
    let Some(first) = args.next() else {
        return Err(CrabinaryError::InvalidInput {
            context: "crabinary",
            detail: "expected one of: check, build, run, test, lsp".to_owned(),
        });
    };

    if first == "--coordinator" {
        let root = args.next().ok_or_else(|| CrabinaryError::InvalidInput {
            context: "coordinator",
            detail: "missing root".to_owned(),
        })?;
        run_coordinator(std::path::Path::new(&root))?;
        return Ok(0);
    }

    if first == "--worker" {
        let role_arg = args.next().ok_or_else(|| CrabinaryError::InvalidInput {
            context: "crabinary --worker",
            detail: "expected role: syntax, semantic, or external".to_owned(),
        })?;
        let role =
            WorkerRole::from_cli_arg(&role_arg).ok_or_else(|| CrabinaryError::InvalidInput {
                context: "crabinary --worker",
                detail: format!("unknown worker role `{role_arg}`"),
            })?;
        run_worker(role)?;
        return Ok(0);
    }

    let command = match first.as_str() {
        "check" => CliCommand::Check,
        "build" => CliCommand::Build,
        "run" => CliCommand::Run,
        "test" => CliCommand::Test,
        "lsp" => {
            run_lsp_stdio()?;
            return Ok(0);
        }
        other => {
            return Err(CrabinaryError::InvalidInput {
                context: "crabinary",
                detail: format!("unknown subcommand `{other}`"),
            });
        }
    };

    let cwd = env::current_dir().map_err(|e| CrabinaryError::io("current directory", e))?;
    let args: Vec<_> = args.collect();
    let mut request = CliRequest {
        command,
        trust: WorkspaceTrust::Untrusted,
        workspace_root: cwd,
        args,
    };
    request.trust = WorkspaceTrust::Trusted(TrustGrant::full(workspace_root_for(&request)?));
    let outcome = execute_cli_command(&request)?;
    Ok(outcome.exit_code)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from),
        Err(err) => {
            eprintln!("crabinary: {err}");
            ExitCode::from(101)
        }
    }
}
