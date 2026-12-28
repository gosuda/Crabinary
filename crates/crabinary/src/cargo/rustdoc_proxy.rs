//! Rustdoc proxy that routes doctest execution through the validated runtime handoff.

use std::ffi::OsString;
use std::io;
use std::path::PathBuf;
use std::process::Command;

use crate::policy::REMOVED_VARIABLES;

/// Executes the real rustdoc with doctest runs delegated to the capture runner.
///
/// # Errors
///
/// Returns an I/O error when the real rustdoc cannot be spawned or waited on.
pub(crate) fn rustdoc_proxy(args: &[OsString]) -> io::Result<u8> {
    let Some(real) = std::env::var_os("CRABINARY_RUSTDOC_REAL") else {
        return Ok(101);
    };
    let preserved = preserved_capture_env();
    let capture = capture_runtool_parameters()?;
    let runtool = capture
        .as_ref()
        .map(|(crab, tool_args)| (crab.as_path(), tool_args.as_slice()));
    let rewritten = crate::compiler_1_101::rewrite_rustdoc_args(args, runtool);
    let mut command = Command::new(real);
    command.args(rewritten);
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
    }
    for (key, value) in preserved {
        if let Some(val) = value {
            command.env(key, val);
        }
    }
    if capture.is_some() {
        command.env("CRABINARY_RUSTDOC_DOCTEST", "1");
    }
    let status = command.status()?;
    Ok(u8::try_from(platform::process::exit_code(status)).unwrap_or(101))
}

fn preserved_capture_env() -> [(&'static str, Option<OsString>); 8] {
    [
        (
            "CRABINARY_CAPTURE_BIN",
            std::env::var_os("CRABINARY_CAPTURE_BIN"),
        ),
        (
            "CRABINARY_CAPTURE_DIR",
            std::env::var_os("CRABINARY_CAPTURE_DIR"),
        ),
        (
            "CRABINARY_CAPTURE_PATH_ENTRY",
            std::env::var_os("CRABINARY_CAPTURE_PATH_ENTRY"),
        ),
        (
            "CRABINARY_CAPTURE_STAGE_DIR",
            std::env::var_os("CRABINARY_CAPTURE_STAGE_DIR"),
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
        (
            "CRABINARY_ORIG_STORE",
            std::env::var_os("CRABINARY_ORIG_STORE"),
        ),
    ]
}

fn capture_runtool_parameters() -> io::Result<Option<(PathBuf, Vec<OsString>)>> {
    let Some(control_dir) = std::env::var_os("CRABINARY_CAPTURE_DIR") else {
        return Ok(None);
    };
    let crab = platform::process::current_executable()?;
    let tool_args = vec![
        OsString::from(super::CAPTURE_INVOCATION),
        control_dir,
        OsString::from("pipe"),
    ];
    Ok(Some((crab, tool_args)))
}
