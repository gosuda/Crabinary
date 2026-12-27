//! S1 Cargo coordinator: policy freshness, `--no-store`, unit receipt validation, live revocation retry, and command receipt persistence (D20, D21, D46, D51).

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::io::{self, BufReader, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};
use std::time::Instant;

use receipt::canonical;
use receipt::capability::Uses;
use receipt::grant::Grant;
use receipt::keys::Pin;
use receipt::receipt::{Receipt, ReceiptId};
use receipt::snapshot::Saved;

use super::REMOVED_VARIABLES;
use super::messages::{read_build_phase, stream_remaining_stdout};
use super::no_store::{NoStoreError, NoStoreGuard};
use super::request::CargoRequest;
use super::verify::{VerifiedUnits, verify_artifacts};
use crate::authority_host::PLATFORM_AUTHORITY_HOST;
use crate::policy;
use crate::receipt_io::{write_atomic_bytes, write_canonical_json};

struct AttemptOutcome {
    exit_status: u8,
    policy_hex: String,
    revocations_label: String,
    verified: VerifiedUnits,
}

enum CoordinatorFailure {
    StoreMissing,
    StoreWriteFailed(PathBuf),
    AdapterDamaged,
    ReceiptMissing(String),
    RevokedAfterRetry,
}

impl CoordinatorFailure {
    fn diagnostic(&self) -> String {
        match self {
            CoordinatorFailure::StoreMissing => String::from(
                "crab: StoreWriteFailed: store directory is unavailable: set CRABINARY_STORE or HOME",
            ),
            CoordinatorFailure::StoreWriteFailed(path) => format!(
                "crab: StoreWriteFailed: store write failed: {}: check store permissions",
                path.display()
            ),
            CoordinatorFailure::AdapterDamaged => String::from(
                "crab: AdapterDamaged: adapter digest or load failure: check the pinned toolchain",
            ),
            CoordinatorFailure::ReceiptMissing(file) => format!(
                "crab: ReceiptMissing: missing or invalid unit receipt for {file}: rebuild the workspace"
            ),
            CoordinatorFailure::RevokedAfterRetry => String::from(
                "crab: EffectFailed: used grant was revoked on retry: rerun the command",
            ),
        }
    }
}

/// Runs a coordinated S1 Cargo command end-to-end.
///
/// # Errors
///
/// Returns an I/O error only when fundamental process metadata (such as `cwd` or `current_exe`) fails.
pub fn execute(pin: Pin, grants: &[Grant], args: &[OsString]) -> io::Result<u8> {
    let started = Instant::now();
    let req = CargoRequest::resolve(pin, args)?;
    let store_dir = platform::fs::store_directory();
    if !req.no_store && store_dir.is_none() {
        return finish_with_error(&req, grants, started, &CoordinatorFailure::StoreMissing);
    }
    let no_store_guard = match prepare_optional_no_store(&req) {
        Ok(guard) => guard,
        Err(failure) => return finish_with_error(&req, grants, started, &failure),
    };
    let adapter_copy = no_store_guard.as_ref().map(NoStoreGuard::adapter_copy);
    run_with_single_revocation_retry(&req, grants, store_dir.as_deref(), adapter_copy, started)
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
    started: Instant,
) -> io::Result<u8> {
    for _ in 0..2 {
        match run_single_attempt(req, grants, store_dir, adapter_copy) {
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
) -> Result<Option<AttemptOutcome>, CoordinatorFailure> {
    let authority = platform::fs::authority_directory();
    let (policy_hex, revocations_label) =
        policy::compute_with_revocations(authority.as_deref(), grants).map_err(|_| {
            CoordinatorFailure::StoreWriteFailed(req.target_dir.join("crabinary/policy"))
        })?;
    sync_policy_file(&req.target_dir, &policy_hex)?;
    let Some((exit_status, verified)) =
        spawn_verify_and_stream(req, &policy_hex, store_dir, adapter_copy)?
    else {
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
    write_atomic_bytes(&policy_path, policy_hex.as_bytes())
        .map_err(CoordinatorFailure::StoreWriteFailed)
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
    crab: &Path,
    policy_hex: &str,
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
) -> Command {
    let mut cmd = Command::new(resolve_cargo_executable());
    cmd.args(&req.cargo_args)
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit());
    for name in REMOVED_VARIABLES {
        cmd.env_remove(name);
    }
    cmd.env("RUSTC", crab)
        .env("CRABINARY_ROLE", "compiler")
        .env("CARGO_CACHE_RUSTC_INFO", "0")
        .env("CRABINARY_REQUEST_POLICY", policy_hex)
        .env("CRABINARY_RECEIPTS", &req.receipts_dir)
        .env("CRABINARY_PROFILE", &req.profile);
    match store_dir {
        Some(dir) => cmd.env("CRABINARY_STORE", dir),
        None => cmd.env_remove("CRABINARY_STORE"),
    };
    if let Some(copy) = adapter_copy {
        cmd.env("CRABINARY_ADAPTER_COPY", copy);
    }
    cmd
}

fn spawn_verify_and_stream(
    req: &CargoRequest,
    policy_hex: &str,
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let crab = platform::process::current_executable()
        .map_err(|_| CoordinatorFailure::RevokedAfterRetry)?;
    let mut cmd = build_cargo_command(req, &crab, policy_hex, store_dir, adapter_copy);
    let fail = || CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone());
    let mut child = cmd.spawn().map_err(|_| fail())?;
    let Some(stdout) = child.stdout.take() else {
        kill_and_reap(&mut child);
        return Err(fail());
    };
    let mut reader = BufReader::new(stdout);
    let Ok(build) = read_build_phase(&mut reader, req.json_stream, req.user_wants_json_stdout)
    else {
        kill_and_reap(&mut child);
        return Err(fail());
    };
    let verified = match verify_artifacts(
        &build.artifacts,
        &req.receipts_dir,
        policy_hex,
        &req.profile,
    ) {
        Ok(units) => units,
        Err(missing) => {
            kill_and_reap(&mut child);
            return Err(CoordinatorFailure::ReceiptMissing(missing));
        }
    };
    if used_grants_revoked(&verified.grants) {
        kill_and_reap(&mut child);
        return Ok(None);
    }
    forward_live_runtime_stdout(&mut reader, &build.buffered_stdout);
    let status = child.wait().map_err(|_| fail())?;
    if used_grants_revoked(&verified.grants) {
        return Ok(None);
    }
    let code = u8::try_from(status.code().unwrap_or(101)).unwrap_or(101);
    Ok(Some((code, verified)))
}

fn forward_live_runtime_stdout<R: io::Read>(reader: &mut R, buffered_stdout: &[u8]) {
    if flush_stdout(buffered_stdout).is_ok() {
        let mut stdout = io::stdout();
        let _ = stream_remaining_stdout(reader, &mut stdout);
    }
}

fn kill_and_reap(child: &mut Child) {
    let _ = child.kill();
    let _ = child.wait();
}

fn build_command_receipt(
    req: &CargoRequest,
    outcome: &AttemptOutcome,
    started: Instant,
) -> Receipt<Saved> {
    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let timings = BTreeMap::from([(String::from("total_us"), elapsed_us)]);
    Receipt::new(
        ReceiptId::Command {
            request_digest: req.request_digest,
        },
        outcome.verified.inputs.clone(),
        outcome.verified.lanes.clone(),
        outcome.verified.grants.clone(),
        req.pin,
        outcome.verified.store_hits.clone(),
        timings,
    )
    .with_policy(outcome.policy_hex.clone())
    .with_revocations(outcome.revocations_label.clone())
    .with_units(outcome.verified.unit_keys.clone())
    .with_exit_status(outcome.exit_status)
}

fn persist_command_receipt(
    req: &CargoRequest,
    receipt: Receipt<Saved>,
    status: u8,
) -> io::Result<u8> {
    let destination = req
        .receipts_dir
        .join(format!("{}.json", req.request_digest.digest().to_hex()));
    match write_canonical_json(&destination, &receipt) {
        Ok(()) => Ok(status),
        Err(failed_path) => emit_receipt_write_failure(&failed_path, receipt),
    }
}

fn finish_with_error(
    req: &CargoRequest,
    grants: &[Grant],
    started: Instant,
    failure: &CoordinatorFailure,
) -> io::Result<u8> {
    let authority = platform::fs::authority_directory();
    let (policy_hex, revocations_label) =
        policy::compute_with_revocations(authority.as_deref(), grants)
            .unwrap_or_else(|_| (String::new(), String::from("unresolved")));
    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let timings = BTreeMap::from([(String::from("total_us"), elapsed_us)]);
    let mut receipt = Receipt::new(
        ReceiptId::Command {
            request_digest: req.request_digest,
        },
        Vec::new(),
        None,
        Uses::default(),
        req.pin,
        Vec::new(),
        timings,
    )
    .with_revocations(revocations_label)
    .with_units(Vec::new())
    .with_exit_status(101);
    if !policy_hex.is_empty() {
        receipt = receipt.with_policy(policy_hex);
    }
    let destination = req
        .receipts_dir
        .join(format!("{}.json", req.request_digest.digest().to_hex()));
    match write_canonical_json(&destination, &receipt) {
        Ok(()) => {
            eprintln!("{}", failure.diagnostic());
            Ok(101)
        }
        Err(failed_path) => emit_error_with_receipt_fallback(failure, &failed_path, receipt),
    }
}

fn emit_error_with_receipt_fallback(
    failure: &CoordinatorFailure,
    failed_path: &Path,
    receipt: Receipt<Saved>,
) -> io::Result<u8> {
    if matches!(failure, CoordinatorFailure::StoreWriteFailed(_)) {
        return emit_receipt_write_failure(failed_path, receipt);
    }
    eprintln!("{}", failure.diagnostic());
    let fallback = receipt.with_receipt_write_failed(failed_path.to_string_lossy().into_owned());
    let line = canonical::to_line(&fallback).map_err(io::Error::other)?;
    io::stderr().write_all(&line)?;
    Ok(101)
}

fn emit_receipt_write_failure(failed_path: &Path, receipt: Receipt<Saved>) -> io::Result<u8> {
    eprintln!(
        "crab: StoreWriteFailed: store write failed: {}: check store permissions",
        failed_path.display()
    );
    let fallback = receipt.with_receipt_write_failed(failed_path.to_string_lossy().into_owned());
    let line = canonical::to_line(&fallback).map_err(io::Error::other)?;
    io::stderr().write_all(&line)?;
    Ok(101)
}
