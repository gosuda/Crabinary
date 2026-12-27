//! Cargo runtime validation through Cargo's gated runner handoff.

use std::collections::HashSet;
use std::ffi::OsString;
use std::io::{self, BufReader, IsTerminal as _};
use std::path::Path;
use std::process::{Child, ChildStdout, Command};

use super::super::request::CargoRequest;
use super::super::verify::{VerifiedArtifactFile, VerifiedUnits};
use super::capture::{
    CaptureControl, RunnerEnvPatch, string_runner_command, terminate_descendants_of,
};
use super::outcome::CoordinatorFailure;
use crate::cargo_1_101::{self, ExecutionKind, ResolvedRunner};

pub(super) fn use_capture_runtime(req: &CargoRequest) -> bool {
    req.execution == ExecutionKind::RunsCode
}

fn resolve_rustdoc_executable(req: &CargoRequest, orig_rustdoc: Option<&OsString>) -> OsString {
    if let (Ok(cwd), Ok(home)) = (
        platform::process::working_directory(),
        platform::artifact::cargo_home(),
    ) && let Ok(Some(configured)) =
        cargo_1_101::configured_rustdoc(&req.cargo_args, orig_rustdoc, &cwd, &home)
    {
        return configured;
    }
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
        prepare_capture_command(req, &crab, &control, policy_hex, store_dir, adapter_copy)?;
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
) -> Result<(Command, bool), CoordinatorFailure> {
    let terminal_mode = io::stdout().is_terminal() && !req.user_wants_json_stdout;
    let (capture_args, env_patch) = capture_cargo_args(req, crab, control, terminal_mode)
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let mut command = super::build_cargo_command(
        req,
        &capture_args,
        crab,
        policy_hex,
        store_dir,
        adapter_copy,
    );
    apply_capture_env(&mut command, req, crab, control, terminal_mode, env_patch);
    let isolated = isolate_unless_terminal(&mut command);
    Ok((command, isolated))
}

fn apply_capture_env(
    command: &mut Command,
    req: &CargoRequest,
    crab: &Path,
    control: &CaptureControl,
    terminal_mode: bool,
    env_patch: RunnerEnvPatch,
) {
    let orig_rustc = std::env::var_os("RUSTC");
    let orig_rustdoc = std::env::var_os("RUSTDOC");
    let real_rustdoc = resolve_rustdoc_executable(req, orig_rustdoc.as_ref());
    set_or_remove_env(command, "CRABINARY_ORIG_RUSTC", orig_rustc);
    set_or_remove_env(command, "CRABINARY_ORIG_RUSTDOC", orig_rustdoc);
    apply_runner_env_patch(command, env_patch);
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

fn apply_runner_env_patch(command: &mut Command, env_patch: RunnerEnvPatch) {
    if let Some(bin_spec) = env_patch.capture_bin {
        command.env("CRABINARY_CAPTURE_BIN", bin_spec);
    }
    if let Some(added_dir) = env_patch.prepended_path_dir
        && let Some(joined_path) = prepend_path_dir(&added_dir, std::env::var_os("PATH").as_deref())
    {
        command.env("PATH", joined_path);
        command.env("CRABINARY_CAPTURE_PATH_ENTRY", added_dir);
    }
}

fn set_or_remove_env(command: &mut Command, key: &str, value: Option<OsString>) {
    match value {
        Some(val) => {
            command.env(key, val);
        }
        None => {
            command.env_remove(key);
        }
    }
}

fn prepend_path_dir(dir: &Path, existing: Option<&std::ffi::OsStr>) -> Option<OsString> {
    let mut paths = vec![dir.to_path_buf()];
    if let Some(raw) = existing {
        paths.extend(std::env::split_paths(raw));
    }
    std::env::join_paths(paths).ok()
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
        (
            &buffered_stdout,
            &verified.executable_files,
            build_succeeded,
            isolated,
        ),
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
    options: (&[u8], &[VerifiedArtifactFile], bool, bool),
) -> Result<(), CoordinatorFailure> {
    let (buffered_stdout, executable_files, build_succeeded, isolated) = options;
    if let Err(error) = super::flush_stdout(buffered_stdout) {
        stop_capture(child, control, isolated);
        return Err(CoordinatorFailure::StdoutForwardFailed(error.to_string()));
    }
    if build_succeeded
        && (control
            .write_verified_executables(executable_files)
            .is_err()
            || control.release().is_err())
    {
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

fn capture_cargo_args(
    req: &CargoRequest,
    crab: &Path,
    control: &CaptureControl,
    terminal_mode: bool,
) -> io::Result<(Vec<OsString>, RunnerEnvPatch)> {
    let mut out = req.cargo_args.clone();
    let mode = if terminal_mode { "terminal" } else { "pipe" };
    let (injected, patch) = build_runner_overrides(req, crab, control, mode)?;
    let insert_at = cargo_1_101::cargo_option_scan_len(&out);
    out.splice(insert_at..insert_at, injected);
    Ok((out, patch))
}

fn build_runner_overrides(
    req: &CargoRequest,
    crab: &Path,
    control: &CaptureControl,
    mode: &str,
) -> io::Result<(Vec<OsString>, RunnerEnvPatch)> {
    let cwd = platform::process::working_directory().ok();
    let cargo_home = platform::artifact::cargo_home().ok();
    let triples = deduplicated_targets(&req.targets);
    let mut out = Vec::with_capacity(triples.len() * 2);
    let mut patch = RunnerEnvPatch::default();
    for (slot, triple) in triples.iter().enumerate() {
        let resolved = lookup_user_runner(
            &req.cargo_args,
            triple,
            cwd.as_deref(),
            cargo_home.as_deref(),
        );
        let string_toml = matches!(
            resolved,
            ResolvedRunner::Selected {
                exact_string_toml: true,
                ..
            }
        );
        let chain_id = control.write_chain_spec(slot, &resolved)?;
        let assignment = format_runner_config(
            triple,
            crab,
            control,
            mode,
            &chain_id,
            string_toml,
            &mut patch,
        )?;
        out.push(OsString::from("--config"));
        out.push(OsString::from(assignment));
    }
    Ok((out, patch))
}

fn lookup_user_runner(
    cargo_args: &[OsString],
    triple: &str,
    cwd: Option<&Path>,
    cargo_home: Option<&Path>,
) -> ResolvedRunner {
    let (Some(dir), Some(home)) = (cwd, cargo_home) else {
        return ResolvedRunner::Selected {
            words: Vec::new(),
            exact_string_toml: false,
        };
    };
    cargo_1_101::configured_runner_for_target(cargo_args, triple, dir, home).unwrap_or(
        ResolvedRunner::Selected {
            words: Vec::new(),
            exact_string_toml: false,
        },
    )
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
    control: &CaptureControl,
    mode: &str,
    chain_id: &str,
    string_toml: bool,
    patch: &mut RunnerEnvPatch,
) -> io::Result<String> {
    if string_toml {
        let joined = string_runner_command(control, crab, mode, chain_id, patch)?;
        return Ok(format!("target.{triple}.runner={}", toml_string(&joined)));
    }
    let crab_str = crab.to_string_lossy();
    let items = [
        toml_string(&crab_str),
        toml_string(crate::cargo::CAPTURE_INVOCATION),
        toml_string("__crabinary_env_dir"),
        toml_string(mode),
        toml_string(chain_id),
    ];
    Ok(format!("target.{triple}.runner=[{}]", items.join(",")))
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
