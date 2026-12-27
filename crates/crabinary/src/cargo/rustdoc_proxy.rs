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
    let preserved = [
        (
            "CRABINARY_CAPTURE_DIR",
            std::env::var_os("CRABINARY_CAPTURE_DIR"),
        ),
        (
            "CRABINARY_CAPTURE_TTY",
            std::env::var_os("CRABINARY_CAPTURE_TTY"),
        ),
        (
            "CRABINARY_ORIG_RUSTC",
            std::env::var_os("CRABINARY_ORIG_RUSTC"),
        ),
        (
            "CRABINARY_ORIG_RUSTDOC",
            std::env::var_os("CRABINARY_ORIG_RUSTDOC"),
        ),
    ];
    let mut command = Command::new(real);
    command.args(args);
    inject_test_runtool(&mut command, args)?;
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
    }
    for (key, value) in preserved {
        if let Some(val) = value {
            command.env(key, val);
        }
    }
    let status = command.status()?;
    Ok(u8::try_from(platform::process::exit_code(status)).unwrap_or(101))
}

fn inject_test_runtool(command: &mut Command, args: &[OsString]) -> io::Result<()> {
    if !args.iter().any(|arg| arg.to_str() == Some("--test"))
        || args
            .iter()
            .any(|arg| arg.to_str() == Some("--test-runtool"))
    {
        return Ok(());
    }
    let Some(control_dir) = std::env::var_os("CRABINARY_CAPTURE_DIR") else {
        return Ok(());
    };
    let crab = platform::process::current_executable()?;
    command
        .arg("--test-runtool")
        .arg(crab)
        .arg("--test-runtool-arg")
        .arg(super::CAPTURE_INVOCATION)
        .arg("--test-runtool-arg")
        .arg(control_dir)
        .arg("--test-runtool-arg")
        .arg("pipe");
    Ok(())
}
