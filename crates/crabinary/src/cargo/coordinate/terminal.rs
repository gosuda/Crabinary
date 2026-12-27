//! Interactive-terminal Cargo runtime validation and direct execution.

use std::ffi::OsString;
use std::fs::OpenOptions;
use std::io::{self, BufRead as _, BufReader, IsTerminal as _, Write as _};
use std::path::Path;
use std::process::{Child, ChildStdin, ChildStdout, Stdio};

use super::super::request::{CargoRequest, ExecutionKind, RuntimeTarget};
use super::super::verify::VerifiedUnits;
use super::outcome::CoordinatorFailure;
use crate::cargo_1_101;

pub(super) fn use_direct_terminal_runtime(req: &CargoRequest) -> bool {
    cfg!(unix)
        && req.command == "run"
        && req.runtime_target == RuntimeTarget::Host
        && req.execution == ExecutionKind::RunsCode
        && !req.user_wants_json_stdout
        && io::stdin().is_terminal()
        && io::stdout().is_terminal()
        && terminal_device_available()
        && !configured_runner(req)
}

#[cfg(unix)]
fn terminal_device_available() -> bool {
    OpenOptions::new()
        .read(true)
        .write(true)
        .open("/dev/tty")
        .is_ok()
}

#[cfg(not(unix))]
fn terminal_device_available() -> bool {
    false
}

fn configured_runner(req: &CargoRequest) -> bool {
    let Ok(cwd) = platform::process::working_directory() else {
        return true;
    };
    let Ok(cargo_home) = platform::artifact::cargo_home() else {
        return true;
    };
    super::super::config::configured_runner_present(&req.cargo_args, &cwd, &cargo_home)
        .unwrap_or(true)
}

pub(super) fn spawn_direct_terminal_runtime(
    req: &CargoRequest,
    policy_hex: &str,
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let crab = platform::process::current_executable()
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let capture_args = capture_cargo_args(req, &crab);
    let mut command = super::build_cargo_command(
        req,
        &capture_args,
        &crab,
        policy_hex,
        store_dir,
        adapter_copy,
        true,
    );
    command.stdin(Stdio::piped());
    let mut child = command
        .spawn()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    let (stdout, stdin) = take_terminal_pipes(req, &mut child)?;
    let mut reader = BufReader::new(stdout);
    run_capture_handshake(req, policy_hex, &mut child, &mut reader, stdin)
}

fn take_terminal_pipes(
    req: &CargoRequest,
    child: &mut Child,
) -> Result<(ChildStdout, ChildStdin), CoordinatorFailure> {
    let missing = || CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone());
    let Some(stdout) = child.stdout.take() else {
        super::kill_and_reap(child);
        return Err(missing());
    };
    let Some(stdin) = child.stdin.take() else {
        super::kill_and_reap(child);
        return Err(missing());
    };
    Ok((stdout, stdin))
}

fn run_capture_handshake(
    req: &CargoRequest,
    policy_hex: &str,
    child: &mut Child,
    reader: &mut BufReader<ChildStdout>,
    stdin: ChildStdin,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let (buffered_stdout, verified, build_succeeded) =
        super::read_and_verify_build(req, policy_hex, child, reader)?;
    if super::used_grants_revoked(&verified.grants) {
        stop_capture(child, stdin);
        return Ok(None);
    }
    if let Err(failure) = prepare_capture_output(reader, &buffered_stdout, build_succeeded) {
        stop_capture(child, stdin);
        return Err(failure);
    }
    if !build_succeeded {
        drop(stdin);
        let status = child
            .wait()
            .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
        return super::post_wait_outcome(req, status, verified);
    }
    write_release(child, stdin)?;
    if let Err(error) = super::stream_remaining_stdout(reader, &mut io::stdout()) {
        super::kill_and_reap(child);
        return Err(CoordinatorFailure::StdoutForwardFailed(error.to_string()));
    }
    let status = child
        .wait()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    super::post_wait_outcome(req, status, verified)
}

fn prepare_capture_output(
    reader: &mut BufReader<ChildStdout>,
    buffered_stdout: &[u8],
    build_succeeded: bool,
) -> Result<(), CoordinatorFailure> {
    if build_succeeded && !capture_ready(reader) {
        return Err(CoordinatorFailure::StdoutForwardFailed(String::from(
            "terminal runner handshake missing",
        )));
    }
    super::flush_stdout(buffered_stdout)
        .map_err(|error| CoordinatorFailure::StdoutForwardFailed(error.to_string()))
}

fn stop_capture(child: &mut Child, stdin: ChildStdin) {
    drop(stdin);
    super::kill_and_reap(child);
}

fn capture_ready(reader: &mut BufReader<ChildStdout>) -> bool {
    let mut line = Vec::new();
    matches!(
        reader.read_until(b'\n', &mut line),
        Ok(count) if count > 0 && line == crate::cargo::CAPTURE_READY_LINE
    )
}

fn write_release(child: &mut Child, mut stdin: ChildStdin) -> Result<(), CoordinatorFailure> {
    let result = stdin.write_all(b"\n").and_then(|()| stdin.flush());
    drop(stdin);
    if result.is_err() {
        super::kill_and_reap(child);
        return Err(CoordinatorFailure::StdoutForwardFailed(String::from(
            "terminal runner release failed",
        )));
    }
    Ok(())
}

fn capture_cargo_args(req: &CargoRequest, crab: &Path) -> Vec<OsString> {
    let mut out = req.cargo_args.clone();
    let cargo_len = out.get(1..).map_or(0, cargo_1_101::run_cargo_option_len);
    let insert_at = 1 + cargo_len;
    let config = format!(
        "target.{}.runner=[{}, \"{}\"]",
        platform::host::HOST_TRIPLE,
        toml_string(crab),
        crate::cargo::CAPTURE_INVOCATION
    );
    out.splice(
        insert_at..insert_at,
        [OsString::from("--config"), OsString::from(config)],
    );
    out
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
