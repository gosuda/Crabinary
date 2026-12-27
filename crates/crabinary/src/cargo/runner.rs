//! Internal Cargo runner handoff used after terminal compile validation.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, Read as _, Write as _};
use std::process::{Command, Stdio};

use super::REMOVED_VARIABLES;

pub(crate) const CAPTURE_INVOCATION: &str = "__crabinary_capture_runner";
pub(crate) const CAPTURE_READY_LINE: &[u8] = b"crabinary-runner-ready\n";

/// Executes the program Cargo selected, after the coordinator releases stdin.
///
/// # Errors
///
/// Returns an I/O error when the control handshake, terminal, spawn, or wait fails.
pub(crate) fn capture_runner(args: &[OsString]) -> io::Result<u8> {
    let Some(program) = args.first() else {
        return Ok(101);
    };
    write_ready()?;
    if !read_release()? {
        return Ok(101);
    }
    execute_on_terminal(program, &args[1..])
}

fn write_ready() -> io::Result<()> {
    let mut stdout = io::stdout().lock();
    stdout.write_all(CAPTURE_READY_LINE)?;
    stdout.flush()
}

fn read_release() -> io::Result<bool> {
    let mut byte = [0_u8; 1];
    match io::stdin().read_exact(&mut byte) {
        Ok(()) => Ok(true),
        Err(error) if error.kind() == io::ErrorKind::UnexpectedEof => Ok(false),
        Err(error) => Err(error),
    }
}

#[cfg(unix)]
fn execute_on_terminal(program: &OsString, args: &[OsString]) -> io::Result<u8> {
    let tty_in = OpenOptions::new().read(true).write(true).open("/dev/tty")?;
    let tty_out = tty_in.try_clone()?;
    let mut command = Command::new(program);
    command
        .args(args)
        .stdin(Stdio::from(tty_in))
        .stdout(Stdio::from(tty_out));
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
    }
    let status = command.status()?;
    Ok(u8::try_from(status.code().unwrap_or(101)).unwrap_or(101))
}

#[cfg(not(unix))]
fn execute_on_terminal(program: &OsString, args: &[OsString]) -> io::Result<u8> {
    let _ = (program, args);
    Ok(101)
}
