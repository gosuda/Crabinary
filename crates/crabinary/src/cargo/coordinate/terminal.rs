//! Cargo runtime validation through Cargo's gated runner handoff.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{self, BufReader, IsTerminal as _};
use std::path::Path;
use std::process::{Child, ChildStdout, Command};

use super::super::request::CargoRequest;
use super::super::verify::VerifiedUnits;
use super::capture::{CaptureControl, terminate_descendants_of};
use super::outcome::CoordinatorFailure;
use crate::cargo_1_101::{self, ExecutionKind};

pub(super) fn use_capture_runtime(req: &CargoRequest) -> bool {
    req.execution == ExecutionKind::RunsCode
}

fn resolve_rustdoc_executable(orig_rustdoc: Option<&OsString>) -> OsString {
    if let Some(existing) = orig_rustdoc.filter(|value| !value.is_empty()) {
        return existing.clone();
    }
    let pinned =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustdoc");
    if pinned.is_file() {
        return pinned.into_os_string();
    }
    OsString::from("rustdoc")
}

pub(super) fn spawn_capture_runtime(
    req: &CargoRequest,
    policy_hex: &str,
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let crab = platform::process::current_executable()
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let mut control = CaptureControl::start()
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let (mut command, isolated) =
        prepare_capture_command(req, &crab, &control, policy_hex, store_dir, adapter_copy);
    let mut child = command
        .spawn()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    let Some(stdout) = child.stdout.take() else {
        stop_capture(&mut child, &mut control, isolated);
        return Err(CoordinatorFailure::StoreWriteFailed(
            req.receipts_dir.clone(),
        ));
    };
    let mut reader = BufReader::new(stdout);
    run_capture(
        req,
        policy_hex,
        &mut child,
        &mut reader,
        &mut control,
        isolated,
    )
}

fn prepare_capture_command(
    req: &CargoRequest,
    crab: &Path,
    control: &CaptureControl,
    policy_hex: &str,
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
) -> (Command, bool) {
    let terminal_mode = io::stdout().is_terminal() && !req.user_wants_json_stdout;
    let capture_args = capture_cargo_args(req, crab, terminal_mode);
    let orig_rustc = std::env::var_os("RUSTC");
    let orig_rustdoc = std::env::var_os("RUSTDOC");
    let mut command = super::build_cargo_command(
        req,
        &capture_args,
        crab,
        policy_hex,
        store_dir,
        adapter_copy,
    );
    apply_capture_env(
        &mut command,
        crab,
        control,
        terminal_mode,
        orig_rustc,
        orig_rustdoc,
    );
    let isolated = isolate_unless_terminal(&mut command);
    (command, isolated)
}

fn apply_capture_env(
    command: &mut Command,
    crab: &Path,
    control: &CaptureControl,
    terminal_mode: bool,
    orig_rustc: Option<OsString>,
    orig_rustdoc: Option<OsString>,
) {
    let real_rustdoc = resolve_rustdoc_executable(orig_rustdoc.as_ref());
    match orig_rustc {
        Some(val) => command.env("CRABINARY_ORIG_RUSTC", val),
        None => command.env_remove("CRABINARY_ORIG_RUSTC"),
    };
    match orig_rustdoc {
        Some(val) => command.env("CRABINARY_ORIG_RUSTDOC", val),
        None => command.env_remove("CRABINARY_ORIG_RUSTDOC"),
    };
    command
        .env("RUSTDOC", crab)
        .env("CRABINARY_RUSTDOC_REAL", real_rustdoc)
        .env("CRABINARY_CAPTURE_DIR", control.dir_path());
    if terminal_mode {
        let tty = coordinator_tty_stdout_path();
        if !tty.is_empty() {
            command.env("CRABINARY_CAPTURE_TTY", tty);
        }
    }
}

fn coordinator_tty_stdout_path() -> OsString {
    #[cfg(target_os = "linux")]
    {
        OsString::from(format!(
            "/proc/{}/fd/1",
            platform::process::current_process_id()
        ))
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    {
        OsString::from("/dev/tty")
    }
    #[cfg(not(unix))]
    {
        OsString::new()
    }
}

fn isolate_unless_terminal(command: &mut Command) -> bool {
    if io::stdin().is_terminal() || io::stdout().is_terminal() || io::stderr().is_terminal() {
        return false;
    }
    platform::process::isolate_child(command).is_ok()
}

fn run_capture(
    req: &CargoRequest,
    policy_hex: &str,
    child: &mut Child,
    reader: &mut BufReader<ChildStdout>,
    control: &mut CaptureControl,
    isolated: bool,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let (buffered_stdout, verified, build_succeeded) =
        match super::read_and_verify_build(req, policy_hex, child, reader) {
            Ok(tuple) => tuple,
            Err(err) => {
                stop_capture(child, control, isolated);
                return Err(err);
            }
        };
    if super::used_grants_revoked(&verified.grants) {
        stop_capture(child, control, isolated);
        return Ok(None);
    }
    release_and_forward(
        req,
        child,
        reader,
        control,
        (&buffered_stdout, build_succeeded, isolated),
    )?;
    let status = child
        .wait()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    super::post_wait_outcome(req, status, verified)
}

fn release_and_forward(
    req: &CargoRequest,
    child: &mut Child,
    reader: &mut BufReader<ChildStdout>,
    control: &mut CaptureControl,
    options: (&[u8], bool, bool),
) -> Result<(), CoordinatorFailure> {
    let (buffered_stdout, build_succeeded, isolated) = options;
    if let Err(error) = super::flush_stdout(buffered_stdout) {
        stop_capture(child, control, isolated);
        return Err(CoordinatorFailure::StdoutForwardFailed(error.to_string()));
    }
    if build_succeeded && control.release().is_err() {
        stop_capture(child, control, isolated);
        return Err(CoordinatorFailure::StoreWriteFailed(
            req.receipts_dir.clone(),
        ));
    }
    if let Err(error) = super::stream_remaining_stdout(reader, &mut io::stdout()) {
        stop_capture(child, control, isolated);
        return Err(CoordinatorFailure::StdoutForwardFailed(error.to_string()));
    }
    Ok(())
}

fn stop_capture(child: &mut Child, control: &mut CaptureControl, isolated: bool) {
    control.abort_and_terminate_children();
    if isolated {
        super::kill_process_group_and_reap(child);
    } else {
        let _ = child.kill();
        terminate_descendants_of(child.id());
        let _ = child.wait();
    }
}

fn capture_cargo_args(req: &CargoRequest, crab: &Path, terminal_mode: bool) -> Vec<OsString> {
    let mut out = req.cargo_args.clone();
    let mode = if terminal_mode { "terminal" } else { "pipe" };
    let injected = build_runner_overrides(req, crab, mode);
    let insert_at = cargo_1_101::cargo_option_scan_len(&out);
    out.splice(insert_at..insert_at, injected);
    out
}

fn build_runner_overrides(req: &CargoRequest, crab: &Path, mode: &str) -> Vec<OsString> {
    let cwd = platform::process::working_directory().ok();
    let cargo_home = platform::artifact::cargo_home().ok();
    let triples = deduplicated_targets(&req.targets);
    let mut out = Vec::with_capacity(triples.len() * 2);
    for triple in triples {
        let (chained, string_toml) = lookup_user_runner(
            &req.cargo_args,
            &triple,
            cwd.as_deref(),
            cargo_home.as_deref(),
        );
        let assignment = format_runner_config(&triple, crab, mode, &chained, string_toml);
        out.push(OsString::from("--config"));
        out.push(OsString::from(assignment));
    }
    out
}

fn lookup_user_runner(
    cargo_args: &[OsString],
    triple: &str,
    cwd: Option<&Path>,
    cargo_home: Option<&Path>,
) -> (Vec<String>, bool) {
    let (Some(dir), Some(home)) = (cwd, cargo_home) else {
        return (Vec::new(), false);
    };
    cargo_1_101::configured_runner_for_target(cargo_args, triple, dir, home)
        .unwrap_or_else(|_| (Vec::new(), false))
}

fn deduplicated_targets(targets: &[String]) -> Vec<String> {
    if targets.is_empty() {
        return vec![platform::host::HOST_TRIPLE.to_owned()];
    }
    let mut seen = HashSet::new();
    let mut out = Vec::with_capacity(targets.len());
    for target in targets {
        if seen.insert(target.clone()) {
            out.push(target.clone());
        }
    }
    out
}

fn format_runner_config(
    triple: &str,
    crab: &Path,
    mode: &str,
    user_runner: &[String],
    string_toml: bool,
) -> String {
    let crab_str = crab.to_string_lossy();
    let mut raw = Vec::with_capacity(4 + user_runner.len());
    raw.push(crab_str.as_ref());
    raw.push(crate::cargo::CAPTURE_INVOCATION);
    raw.push("__crabinary_env_dir");
    raw.push(mode);
    for word in user_runner {
        raw.push(word.as_str());
    }
    if string_toml {
        return format!("target.{triple}.runner={}", toml_string(&raw.join(" ")));
    }
    let items: Vec<String> = raw.into_iter().map(toml_string).collect();
    format!("target.{triple}.runner=[{}]", items.join(","))
}

fn toml_string(text: &str) -> String {
    let mut out = String::from("\"");
    for ch in text.chars() {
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
