//! S1 Cargo coordinator: policy freshness, `--no-store`, unit receipt validation, and live revocation retry (D20, D21, D46, D51).

mod capture;
mod outcome;
mod terminal;

use std::ffi::OsString;
use std::io::{self, BufReader, IsTerminal as _, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdout, Command, ExitStatus, Stdio};
use std::time::{Instant, SystemTime};

use platform::fs::ContainedDirectory;
use receipt::capability::Uses;
use receipt::grant::Grant;
use receipt::keys::Pin;

use super::messages::{read_build_phase, stream_remaining_stdout};
use super::no_store::{NoStoreError, NoStoreGuard};
use super::request::{CargoRequest, normalize_absolute, resolve_path};
use super::verify::{VerifiedUnits, verify_artifacts};
use crate::authority_host::PLATFORM_AUTHORITY_HOST;
use crate::cargo_1_101::ExecutionKind;
use crate::policy::{self, REMOVED_VARIABLES};
use crate::receipt_auth::{ReceiptAuthKey, ensure_private_receipts_tree};
use capture::terminate_descendants_of;
use outcome::{
    AttemptOutcome, CoordinatorFailure, build_command_receipt, finish_with_error,
    persist_command_receipt,
};

struct AttemptEnv<'a> {
    policy_hex: &'a str,
    store_dir: Option<&'a Path>,
    adapter_copy: Option<&'a Path>,
    auth_key: &'a ReceiptAuthKey,
}

/// Runs a coordinated S1 Cargo command end-to-end.
///
/// # Errors
///
/// Returns an I/O error only when fundamental process metadata (such as `cwd` or `current_exe`) fails.
pub fn execute(
    pin: Pin,
    grants: &[Grant],
    targets: &[String],
    args: &[OsString],
) -> io::Result<u8> {
    let started = Instant::now();
    let req = CargoRequest::resolve(pin, targets, args)?;
    if !req.json_stream {
        return run_informational(&req);
    }
    let store_dir = resolve_absolute_store_dir()?;
    if !req.no_store && store_dir.is_none() {
        return finish_with_error(&req, grants, started, &CoordinatorFailure::StoreMissing);
    }
    let Ok(auth_key) = ReceiptAuthKey::prepare(store_dir.as_deref(), &req.target_dir, req.no_store)
    else {
        let failed_path = store_dir
            .clone()
            .unwrap_or_else(|| req.target_dir.join("crabinary"));
        return finish_with_error(
            &req,
            grants,
            started,
            &CoordinatorFailure::StoreWriteFailed(failed_path),
        );
    };
    let no_store_guard = match prepare_optional_no_store(&req) {
        Ok(guard) => guard,
        Err(failure) => return finish_with_error(&req, grants, started, &failure),
    };
    let adapter_copy = no_store_guard.as_ref().map(NoStoreGuard::adapter_copy);
    run_with_single_revocation_retry(
        &req,
        grants,
        store_dir.as_deref(),
        adapter_copy,
        &auth_key,
        started,
    )
}

fn resolve_absolute_store_dir() -> io::Result<Option<PathBuf>> {
    let Some(raw) = platform::fs::store_directory() else {
        return Ok(None);
    };
    let cwd = platform::process::working_directory()?;
    let joined = resolve_path(&cwd, &raw);
    Ok(Some(normalize_absolute(&joined)))
}

fn run_informational(req: &CargoRequest) -> io::Result<u8> {
    let mut cmd = Command::new(resolve_cargo_executable());
    cmd.args(&req.cargo_args);
    for name in REMOVED_VARIABLES {
        cmd.env_remove(name);
    }
    let status = cmd.status()?;
    Ok(u8::try_from(platform::process::exit_code(status)).unwrap_or(101))
}

fn prepare_optional_no_store(
    req: &CargoRequest,
) -> Result<Option<NoStoreGuard>, CoordinatorFailure> {
    if !req.no_store {
        return Ok(None);
    }
    let request_hex = req.request_digest.digest().to_hex();
    match NoStoreGuard::prepare(&req.target_dir, &request_hex) {
        Ok(guard) => Ok(Some(guard)),
        Err(NoStoreError::AdapterDamaged) => Err(CoordinatorFailure::AdapterDamaged),
        Err(NoStoreError::StoreWriteFailed(path)) => {
            Err(CoordinatorFailure::StoreWriteFailed(path))
        }
    }
}

fn run_with_single_revocation_retry(
    req: &CargoRequest,
    grants: &[Grant],
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
    auth_key: &ReceiptAuthKey,
    started: Instant,
) -> io::Result<u8> {
    for _ in 0..2 {
        match run_single_attempt(req, grants, store_dir, adapter_copy, auth_key) {
            Ok(Some(outcome)) => {
                let receipt = build_command_receipt(req, &outcome, started);
                return persist_command_receipt(req, receipt, outcome.exit_status);
            }
            Ok(None) => {}
            Err(failure) => return finish_with_error(req, grants, started, &failure),
        }
    }
    finish_with_error(req, grants, started, &CoordinatorFailure::RevokedAfterRetry)
}

fn used_grants_revoked(used: &Uses) -> bool {
    let authority = platform::fs::authority_directory();
    receipt::revoke::any_used_revoked(authority.as_deref(), used, &PLATFORM_AUTHORITY_HOST)
}

fn flush_stdout(bytes: &[u8]) -> io::Result<()> {
    if bytes.is_empty() {
        return Ok(());
    }
    let mut stdout = io::stdout().lock();
    stdout.write_all(bytes)?;
    stdout.flush()
}

fn run_single_attempt(
    req: &CargoRequest,
    grants: &[Grant],
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
    auth_key: &ReceiptAuthKey,
) -> Result<Option<AttemptOutcome>, CoordinatorFailure> {
    let authority = platform::fs::authority_directory();
    let (policy_hex, revocations_label) =
        policy::compute_with_revocations(authority.as_deref(), grants).map_err(|_| {
            CoordinatorFailure::StoreWriteFailed(req.target_dir.join("crabinary/policy"))
        })?;
    ensure_private_receipts_tree(&req.target_dir, &req.receipts_dir, Some(auth_key.key_id()))
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    sync_policy_file(&req.target_dir, &policy_hex)?;
    let env = AttemptEnv {
        policy_hex: &policy_hex,
        store_dir,
        adapter_copy,
        auth_key,
    };
    let Some((exit_status, verified)) = spawn_verify_and_stream(req, &env)? else {
        return Ok(None);
    };
    Ok(Some(AttemptOutcome {
        exit_status,
        policy_hex,
        revocations_label,
        verified,
    }))
}

fn sync_policy_file(target_dir: &Path, policy_hex: &str) -> Result<(), CoordinatorFailure> {
    let policy_path = target_dir.join("crabinary").join("policy");
    let root = ContainedDirectory::open_root(target_dir)
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(policy_path.clone()))?;
    let crab = root
        .ensure_shared_child("crabinary")
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(policy_path.clone()))?;
    let _ = crab
        .write_atomic_file("policy", policy_hex.as_bytes())
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(policy_path))?;
    Ok(())
}

fn resolve_cargo_executable() -> OsString {
    if let Some(override_cargo) = std::env::var_os("CARGO").filter(|val| !val.is_empty()) {
        return override_cargo;
    }
    let pinned =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "cargo");
    if pinned.is_file() {
        return pinned.into_os_string();
    }
    OsString::from("cargo")
}

fn build_cargo_command(
    req: &CargoRequest,
    cargo_args: &[OsString],
    crab: &Path,
    env: &AttemptEnv<'_>,
) -> Command {
    let mut cmd = Command::new(resolve_cargo_executable());
    cmd.args(cargo_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    for name in REMOVED_VARIABLES {
        cmd.env_remove(name);
    }
    cmd.env("RUSTC", crab)
        .env("CRABINARY_ROLE", "compiler")
        .env("CARGO_CACHE_RUSTC_INFO", "0")
        .env("CRABINARY_REQUEST_POLICY", env.policy_hex)
        .env("CRABINARY_RECEIPTS", &req.receipts_dir)
        .env("CRABINARY_RECEIPT_KEY_FILE", env.auth_key.key_file())
        .env("CRABINARY_RECEIPT_KEY_ID", env.auth_key.key_id())
        .env("CRABINARY_PROFILE", &req.profile);
    match env.store_dir {
        Some(dir) => cmd.env("CRABINARY_STORE", dir),
        None => cmd.env_remove("CRABINARY_STORE"),
    };
    if let Some(copy) = env.adapter_copy {
        cmd.env("CRABINARY_ADAPTER_COPY", copy);
        cmd.env("CRABINARY_NO_STORE_RUN", no_store_run_nonce());
    }
    cmd
}

fn no_store_run_nonce() -> &'static str {
    use std::sync::OnceLock;

    static NONCE: OnceLock<String> = OnceLock::new();
    NONCE.get_or_init(|| {
        let nanos = SystemTime::now()
            .duration_since(SystemTime::UNIX_EPOCH)
            .map_or(0, |duration| duration.as_nanos());
        format!("{}-{nanos}", platform::process::current_process_id())
    })
}

fn spawn_cargo_with_stdout(
    req: &CargoRequest,
    env: &AttemptEnv<'_>,
) -> Result<(Child, BufReader<ChildStdout>, bool), CoordinatorFailure> {
    let crab = platform::process::current_executable()
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let mut cmd = build_cargo_command(req, &req.cargo_args, &crab, env);
    let isolated =
        !(io::stdin().is_terminal() || io::stdout().is_terminal() || io::stderr().is_terminal())
            && platform::process::isolate_child(&mut cmd).is_ok();
    let mut child = cmd
        .spawn()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    let Some(stdout) = child.stdout.take() else {
        kill_and_reap(&mut child);
        return Err(CoordinatorFailure::StoreWriteFailed(
            req.receipts_dir.clone(),
        ));
    };
    Ok((child, BufReader::new(stdout), isolated))
}

fn read_and_verify_build(
    req: &CargoRequest,
    policy_hex: &str,
    auth_key: &ReceiptAuthKey,
    child: &mut Child,
    reader: &mut BufReader<ChildStdout>,
) -> Result<(Vec<u8>, VerifiedUnits, bool), CoordinatorFailure> {
    let Ok(build) = read_build_phase(reader, req.json_stream, req.user_wants_json_stdout) else {
        kill_and_reap(child);
        return Err(CoordinatorFailure::StoreWriteFailed(
            req.receipts_dir.clone(),
        ));
    };
    match verify_artifacts(
        &build.artifacts,
        &req.receipts_dir,
        auth_key.key(),
        auth_key.key_id(),
        policy_hex,
        &req.profile,
    ) {
        Ok(units) => Ok((build.buffered_stdout, units, build.build_succeeded)),
        Err(missing) => {
            kill_and_reap(child);
            Err(CoordinatorFailure::ReceiptMissing(missing))
        }
    }
}

fn spawn_verify_and_stream(
    req: &CargoRequest,
    env: &AttemptEnv<'_>,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    if terminal::use_capture_runtime(req) {
        return terminal::spawn_capture_runtime(req, env);
    }
    let (mut child, mut reader, isolated) = spawn_cargo_with_stdout(req, env)?;
    let (buffered_stdout, verified, _) =
        read_and_verify_build(req, env.policy_hex, env.auth_key, &mut child, &mut reader)?;
    if used_grants_revoked(&verified.grants) {
        drop(reader);
        stop_child(&mut child, isolated);
        return Ok(None);
    }
    if let Err(error) = forward_live_runtime_stdout(reader, &buffered_stdout) {
        stop_child(&mut child, isolated);
        return Err(CoordinatorFailure::StdoutForwardFailed(error.to_string()));
    }
    let status = child
        .wait()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    post_wait_outcome(req, status, verified)
}

fn stop_child(child: &mut Child, isolated: bool) {
    if isolated {
        kill_process_group_and_reap(child);
    } else {
        let _ = child.kill();
        terminate_descendants_of(child.id());
        let _ = child.wait();
    }
}

fn post_wait_outcome(
    req: &CargoRequest,
    status: ExitStatus,
    verified: VerifiedUnits,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    if used_grants_revoked(&verified.grants) {
        if req.execution == ExecutionKind::RunsCode {
            return Err(CoordinatorFailure::RevokedAfterExecution);
        }
        return Ok(None);
    }
    let code = u8::try_from(platform::process::exit_code(status)).unwrap_or(101);
    Ok(Some((code, verified)))
}

fn forward_live_runtime_stdout(
    mut reader: BufReader<ChildStdout>,
    buffered_stdout: &[u8],
) -> io::Result<()> {
    flush_stdout(buffered_stdout)?;
    let mut stdout = io::stdout();
    stream_remaining_stdout(&mut reader, &mut stdout)
}

fn kill_process_group_and_reap(child: &mut Child) {
    terminate_process_group(child);
    kill_and_reap(child);
}

#[cfg(unix)]
fn terminate_process_group(child: &Child) {
    let group = format!("-{}", child.id());
    let _ = Command::new("sh")
        .args(["-c", "kill -KILL \"$1\"", "sh", &group])
        .status();
}

#[cfg(not(unix))]
fn terminate_process_group(child: &Child) {
    let _ = child;
}

fn kill_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}
