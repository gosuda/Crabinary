//! Internal Cargo runner handoff used after compile validation.

use std::ffi::OsString;
use std::io;
use std::process::{Command, Stdio};

use super::REMOVED_VARIABLES;

pub(crate) const CAPTURE_INVOCATION: &str = "__crabinary_capture_runner";

/// Executes the program Cargo selected after the coordinator releases its control socket.
///
/// # Errors
///
/// Returns an I/O error when the control handshake, terminal, spawn, or wait fails.
pub(crate) fn capture_runner(args: &[OsString]) -> io::Result<u8> {
    capture_runner_unix(args)
}

#[cfg(unix)]
fn capture_runner_unix(args: &[OsString]) -> io::Result<u8> {
    use std::io::{Read as _, Write as _};
    use std::os::unix::net::UnixStream;
    use std::path::PathBuf;

    if args.len() < 3 {
        return Ok(101);
    }
    let mut control = UnixStream::connect(PathBuf::from(&args[0]))?;
    control.write_all(b"ready\n")?;
    let mut byte = [0_u8; 1];
    if control.read_exact(&mut byte).is_err() {
        return Ok(101);
    }
    execute_captured(&args[2], &args[3..], args[1].to_str() == Some("terminal"))
}

#[cfg(not(unix))]
fn capture_runner_unix(args: &[OsString]) -> io::Result<u8> {
    let _ = args;
    Ok(101)
}

fn execute_captured(
    program: &OsString,
    args: &[OsString],
    terminal_stdout: bool,
) -> io::Result<u8> {
    let mut command = Command::new(program);
    command.args(args);
    if terminal_stdout {
        command.stdout(terminal_stdout_stdio()?);
    }
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
    }
    let status = command.status()?;
    Ok(u8::try_from(status.code().unwrap_or(101)).unwrap_or(101))
}

#[cfg(unix)]
fn terminal_stdout_stdio() -> io::Result<Stdio> {
    use std::fs::OpenOptions;

    Ok(Stdio::from(
        OpenOptions::new().write(true).open("/dev/tty")?,
    ))
}

#[cfg(not(unix))]
fn terminal_stdout_stdio() -> io::Result<Stdio> {
    Ok(Stdio::inherit())
}
