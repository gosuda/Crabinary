//! Host Cargo runtime validation through Cargo's runner handoff.

use std::ffi::OsString;
use std::io::{self, BufReader, IsTerminal as _};
use std::path::Path;
use std::process::ChildStdout;

use super::super::request::{CargoRequest, RuntimeTarget};
use super::super::verify::VerifiedUnits;
use super::capture::CaptureControl;
use super::outcome::CoordinatorFailure;
use crate::cargo_1_101::ExecutionKind;

pub(super) fn use_capture_runtime(req: &CargoRequest) -> bool {
    cfg!(unix)
        && req.runtime_target == RuntimeTarget::Host
        && req.execution == ExecutionKind::RunsCode
        && !configured_runner(req)
}

fn resolve_rustdoc_executable() -> OsString {
    if let Some(existing) = std::env::var_os("RUSTDOC").filter(|value| !value.is_empty()) {
        return existing;
    }
    let pinned =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustdoc");
    if pinned.is_file() {
        return pinned.into_os_string();
    }
    OsString::from("rustdoc")
}

fn configured_runner(req: &CargoRequest) -> bool {
    let Ok(cwd) = platform::process::working_directory() else {
        return true;
    };
    let Ok(cargo_home) = platform::artifact::cargo_home() else {
        return true;
    };
    crate::cargo_1_101::configured_runner_present(&req.cargo_args, &cwd, &cargo_home)
        .unwrap_or(true)
}

pub(super) fn spawn_capture_runtime(
    req: &CargoRequest,
    policy_hex: &str,
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let crab = platform::process::current_executable()
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let control = CaptureControl::start()
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let capture_args = capture_cargo_args(req, &crab, &control);
    let mut command = super::build_cargo_command(
        req,
        &capture_args,
        &crab,
        policy_hex,
        store_dir,
        adapter_copy,
    );
    command
        .env("RUSTDOC", &crab)
        .env("CRABINARY_RUSTDOC_REAL", resolve_rustdoc_executable())
        .env("CRABINARY_CAPTURE_SOCKET", control.socket_path())
        .env(
            "CRABINARY_CAPTURE_MODE",
            if io::stdout().is_terminal() {
                "terminal"
            } else {
                "pipe"
            },
        );
    let isolated = isolate_unless_terminal_stdin(&mut command);
    let mut child = command
        .spawn()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    let Some(stdout) = child.stdout.take() else {
        super::kill_and_reap(&mut child);
        return Err(CoordinatorFailure::StoreWriteFailed(
            req.receipts_dir.clone(),
        ));
    };
    let mut reader = BufReader::new(stdout);
    run_capture(req, policy_hex, &mut child, &mut reader, &control, isolated)
}

#[cfg(unix)]
fn isolate_unless_terminal_stdin(command: &mut std::process::Command) -> bool {
    if io::stdin().is_terminal() || io::stdout().is_terminal() {
        return false;
    }
    platform::process::isolate_child(command).is_ok()
}

#[cfg(not(unix))]
fn isolate_unless_terminal_stdin(command: &mut std::process::Command) -> bool {
    let _ = command;
    false
}

fn run_capture(
    req: &CargoRequest,
    policy_hex: &str,
    child: &mut std::process::Child,
    reader: &mut BufReader<ChildStdout>,
    control: &CaptureControl,
    isolated: bool,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let (buffered_stdout, verified, build_succeeded) =
        super::read_and_verify_build(req, policy_hex, child, reader)?;
    if super::used_grants_revoked(&verified.grants) {
        super::kill_and_reap(child);
        return Ok(None);
    }
    if let Err(error) = super::flush_stdout(&buffered_stdout) {
        stop_capture(child, isolated);
        return Err(CoordinatorFailure::StdoutForwardFailed(error.to_string()));
    }
    if build_succeeded {
        control.release();
    }
    if let Err(error) = super::stream_remaining_stdout(reader, &mut io::stdout()) {
        stop_capture(child, isolated);
        return Err(CoordinatorFailure::StdoutForwardFailed(error.to_string()));
    }
    let status = child
        .wait()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    super::post_wait_outcome(req, status, verified)
}

fn stop_capture(child: &mut std::process::Child, isolated: bool) {
    if isolated {
        super::kill_process_group_and_reap(child);
    } else {
        super::kill_and_reap(child);
    }
}

fn capture_cargo_args(req: &CargoRequest, crab: &Path, control: &CaptureControl) -> Vec<OsString> {
    let mut out = req.cargo_args.clone();
    let mode = if io::stdout().is_terminal() {
        "terminal"
    } else {
        "pipe"
    };
    let config = format!(
        "target.{}.runner=[{}, {}, {}, \"{mode}\"]",
        platform::host::HOST_TRIPLE,
        toml_string(crab),
        quoted(crate::cargo::CAPTURE_INVOCATION),
        toml_string(control.socket_path()),
    );
    out.splice(1..1, [OsString::from("--config"), OsString::from(config)]);
    out
}

fn quoted(text: &str) -> String {
    format!("\"{text}\"")
}

fn toml_string(path: &Path) -> String {
    let mut out = String::from("\"");
    for ch in path.to_string_lossy().chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '"' => out.push_str("\\\""),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            '\t' => out.push_str("\\t"),
            ch if ch.is_control() => {
                use std::fmt::Write as _;
                let _ = write!(out, "\\u{:04X}", ch as u32);
            }
            ch => out.push(ch),
        }
    }
    out.push('"');
    out
}
