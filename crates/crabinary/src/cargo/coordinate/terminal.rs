//! Cargo runtime validation through Cargo's gated runner handoff.

use std::ffi::OsString;
use std::io::{self, BufReader, IsTerminal as _};
use std::path::Path;
use std::process::{Child, ChildStdout, Command};

use receipt::mac::KEY_LEN;

use super::super::request::CargoRequest;
use super::super::verify::{VerificationError, VerifiedArtifactFile, VerifiedUnits};
use super::AttemptEnv;
use super::capture::{CaptureControl, terminate_descendants_of};
use super::outcome::CoordinatorFailure;
use crate::cargo_1_101::{
    self, CaptureRunnerRequest, ExecutionKind, SynthesizedCaptureArgs,
    synthesize_capture_runner_args,
};

struct PreparedCapture {
    command: Command,
    isolated: bool,
    has_user_runner: bool,
}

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
    env: &AttemptEnv<'_>,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let crab = platform::process::current_executable()
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let mut control = CaptureControl::start(env.store_dir, &req.target_dir, req.no_store)
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let mut prepared = prepare_capture_command(req, &crab, &control, env)?;
    let mut child = prepared
        .command
        .spawn()
        .map_err(|_| CoordinatorFailure::EffectFailed)?;
    let Some(stdout) = child.stdout.take() else {
        stop_capture(&mut child, &mut control, prepared.isolated);
        return Err(CoordinatorFailure::EffectFailed);
    };
    let mut reader = BufReader::new(stdout);
    run_capture(
        req,
        (env.policy_hex, env.auth_key.key()),
        &mut child,
        &mut reader,
        &mut control,
        (prepared.isolated, prepared.has_user_runner),
    )
}

fn prepare_capture_command(
    req: &CargoRequest,
    crab: &Path,
    control: &CaptureControl,
    env: &AttemptEnv<'_>,
) -> Result<PreparedCapture, CoordinatorFailure> {
    let terminal_mode = io::stdout().is_terminal() && !req.user_wants_json_stdout;
    let synthesized = build_synthesized_capture_args(req, crab, control, terminal_mode)
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    for (slot, runner) in &synthesized.chains {
        control
            .write_chain_spec(*slot, runner)
            .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    }
    let has_user_runner = synthesized.has_user_runner;
    let mut command = super::build_cargo_command(req, &synthesized.cargo_args, crab, env);
    apply_capture_env(&mut command, req, crab, control, terminal_mode, synthesized);
    let isolated = isolate_unless_terminal(&mut command);
    Ok(PreparedCapture {
        command,
        isolated,
        has_user_runner,
    })
}

fn build_synthesized_capture_args(
    req: &CargoRequest,
    crab: &Path,
    control: &CaptureControl,
    terminal_mode: bool,
) -> io::Result<SynthesizedCaptureArgs> {
    let cwd = platform::process::working_directory().ok();
    let cargo_home = platform::artifact::cargo_home().ok();
    synthesize_capture_runner_args(&CaptureRunnerRequest {
        cargo_args: &req.cargo_args,
        targets: &req.targets,
        crab_executable: crab,
        capture_invocation: crate::cargo::CAPTURE_INVOCATION,
        env_dir_sentinel: "__crabinary_env_dir",
        terminal_stdout: terminal_mode,
        launcher_stage_dir: control.stage_dir_path(),
        cwd: cwd.as_deref(),
        cargo_home: cargo_home.as_deref(),
    })
}

fn apply_capture_env(
    command: &mut Command,
    req: &CargoRequest,
    crab: &Path,
    control: &CaptureControl,
    terminal_mode: bool,
    synthesized: SynthesizedCaptureArgs,
) {
    let orig_rustc = std::env::var_os("RUSTC");
    let orig_rustdoc = std::env::var_os("RUSTDOC");
    let orig_store = platform::fs::raw_store_environment();
    let real_rustdoc = resolve_rustdoc_executable(req, orig_rustdoc.as_ref());
    set_or_remove_env(command, "CRABINARY_ORIG_RUSTC", orig_rustc);
    set_or_remove_env(command, "CRABINARY_ORIG_RUSTDOC", orig_rustdoc);
    set_or_remove_env(command, "CRABINARY_ORIG_STORE", orig_store);
    apply_runner_env_patch(command, synthesized);
    command
        .env("RUSTDOC", crab)
        .env("CRABINARY_RUSTDOC_REAL", real_rustdoc)
        .env("CRABINARY_CAPTURE_DIR", control.dir_path())
        .env("CRABINARY_CAPTURE_STAGE_DIR", control.stage_dir_path());
    if terminal_mode {
        let tty = coordinator_tty_stdout_path();
        if !tty.is_empty() {
            command.env("CRABINARY_CAPTURE_TTY", tty);
        }
    }
}

fn apply_runner_env_patch(command: &mut Command, synthesized: SynthesizedCaptureArgs) {
    if let Some(bin_spec) = synthesized.capture_bin_env {
        command.env("CRABINARY_CAPTURE_BIN", bin_spec);
    }
    if let Some(added_dir) = synthesized.prepended_path_dir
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
    policy_and_key: (&str, &[u8; KEY_LEN]),
    child: &mut Child,
    reader: &mut BufReader<ChildStdout>,
    control: &mut CaptureControl,
    flags: (bool, bool),
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let (policy_hex, auth_key) = policy_and_key;
    let (isolated, has_user_runner) = flags;
    let (buffered_stdout, verified, build_succeeded) =
        match super::read_and_verify_build(req, policy_hex, auth_key, reader) {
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
        auth_key,
        child,
        reader,
        control,
        (
            &buffered_stdout,
            &verified.executable_files,
            build_succeeded,
            isolated,
            has_user_runner,
        ),
    )?;
    let status = child.wait().map_err(|_| CoordinatorFailure::EffectFailed)?;
    super::post_wait_outcome(req, status, verified, build_succeeded)
}

fn release_and_forward(
    req: &CargoRequest,
    auth_key: &[u8; KEY_LEN],
    child: &mut Child,
    reader: &mut BufReader<ChildStdout>,
    control: &mut CaptureControl,
    options: (&[u8], &[VerifiedArtifactFile], bool, bool, bool),
) -> Result<(), CoordinatorFailure> {
    let (buffered_stdout, executable_files, build_succeeded, isolated, has_user_runner) = options;
    if build_succeeded && has_user_runner {
        verify_runner_pathname_safety(executable_files)
            .inspect_err(|_| stop_capture(child, control, isolated))?;
    }
    if let Err(error) = super::flush_stdout(buffered_stdout) {
        stop_capture(child, control, isolated);
        return Err(CoordinatorFailure::StdoutForwardFailed(error.to_string()));
    }
    if build_succeeded
        && (control
            .write_verified_executables(executable_files, (&req.receipts_dir, auth_key))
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

fn verify_runner_pathname_safety(files: &[VerifiedArtifactFile]) -> Result<(), CoordinatorFailure> {
    for item in files {
        let meta = item.file.metadata().map_err(|_| {
            CoordinatorFailure::Verification(VerificationError::Unavailable(
                item.path.display().to_string(),
            ))
        })?;
        platform::fs::ensure_trusted_artifact(&item.path, &meta).map_err(|_| {
            CoordinatorFailure::Verification(VerificationError::Unavailable(
                item.path.display().to_string(),
            ))
        })?;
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
