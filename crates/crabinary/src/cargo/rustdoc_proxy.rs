//! Rustdoc proxy that routes doctest execution through the validated runtime handoff.

use std::ffi::OsString;
use std::io;
use std::process::Command;

use super::REMOVED_VARIABLES;

/// Executes the real rustdoc with doctest runs delegated to the capture runner.
///
/// # Errors
///
/// Returns an I/O error when the real rustdoc cannot be spawned or waited on.
pub(crate) fn rustdoc_proxy(args: &[OsString]) -> io::Result<u8> {
    let Some(real) = std::env::var_os("CRABINARY_RUSTDOC_REAL") else {
        return Ok(101);
    };
    let mut command = Command::new(real);
    command.args(args);
    inject_test_runtool(&mut command, args)?;
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
    }
    let status = command.status()?;
    Ok(u8::try_from(status.code().unwrap_or(101)).unwrap_or(101))
}

fn inject_test_runtool(command: &mut Command, args: &[OsString]) -> io::Result<()> {
    if !args.iter().any(|arg| arg.to_str() == Some("--test"))
        || args
            .iter()
            .any(|arg| arg.to_str() == Some("--test-runtool"))
    {
        return Ok(());
    }
    let Some(socket) = std::env::var_os("CRABINARY_CAPTURE_SOCKET") else {
        return Ok(());
    };
    let Some(mode) = std::env::var_os("CRABINARY_CAPTURE_MODE") else {
        return Ok(());
    };
    let crab = platform::process::current_executable()?;
    command
        .arg("--test-runtool")
        .arg(crab)
        .arg("--test-runtool-arg")
        .arg(super::CAPTURE_INVOCATION)
        .arg("--test-runtool-arg")
        .arg(socket)
        .arg("--test-runtool-arg")
        .arg(mode);
    Ok(())
}
