//! Command receipt construction, D31 failure diagnostics, and receipt-write fallback (D31, D51).

use std::collections::BTreeMap;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::time::Instant;

use receipt::canonical;
use receipt::capability::Uses;
use receipt::grant::Grant;
use receipt::receipt::{Receipt, ReceiptId};
use receipt::snapshot::Saved;

use super::super::request::CargoRequest;
use super::super::verify::{VerificationError, VerifiedUnits};
use crate::policy;
use crate::receipt_auth::open_contained_receipts_dir;
use crate::receipt_io::write_canonical_json_in;

pub(super) struct AttemptOutcome {
    pub(super) exit_status: u8,
    pub(super) policy_hex: String,
    pub(super) revocations_label: String,
    pub(super) verified: VerifiedUnits,
}

pub(super) enum CoordinatorFailure {
    StoreMissing,
    StoreWriteFailed(PathBuf),
    AdapterDamaged,
    Verification(VerificationError),
    InvalidStream,
    EffectFailed,
    RevokedAfterRetry,
    RevokedAfterExecution,
    StdoutForwardFailed(String),
}

impl CoordinatorFailure {
    fn diagnostic(&self) -> String {
        match self {
            CoordinatorFailure::StoreMissing => String::from(
                "crab: StoreWriteFailed: store directory is unavailable: set CRABINARY_STORE or HOME",
            ),
            CoordinatorFailure::StoreWriteFailed(path) => format!(
                "crab: StoreWriteFailed: store write failed at {}: check free space and write access",
                crate::cli::escaped(&path.to_string_lossy())
            ),
            CoordinatorFailure::AdapterDamaged => String::from(
                "crab: AdapterDamaged: adapter digest or load failure: check the pinned toolchain",
            ),
            CoordinatorFailure::Verification(error) => verification_diagnostic(error),
            CoordinatorFailure::InvalidStream => String::from(
                "crab: EffectFailed: invalid Cargo message stream: check the Cargo process output",
            ),
            CoordinatorFailure::EffectFailed => {
                String::from("crab: EffectFailed: effect failed: check the effect receipt")
            }
            CoordinatorFailure::RevokedAfterRetry => String::from(
                "crab: EffectFailed: used grant was revoked on retry: rerun the command",
            ),
            CoordinatorFailure::RevokedAfterExecution => String::from(
                "crab: EffectFailed: used grant was revoked during runtime execution: rerun the command",
            ),
            CoordinatorFailure::StdoutForwardFailed(cause) => format!(
                "crab: EffectFailed: stdout forwarding failed ({cause}): check standard output"
            ),
        }
    }
}

fn verification_diagnostic(error: &VerificationError) -> String {
    use crate::cli::escaped;
    match error {
        VerificationError::IndexEntry { path, package } => format!(
            "crab: ReceiptMissing: no index entry for {}: cargo clean -p {}",
            escaped(path),
            escaped(package)
        ),
        VerificationError::PackageIdentity { path } => format!(
            "crab: ReceiptMissing: no package identity for {}: check the compiler-artifact message",
            escaped(path)
        ),
        VerificationError::UnitReceipt { package, target } => {
            let package = escaped(package);
            format!(
                "crab: ReceiptMissing: no valid unit receipt for {package} target {}: cargo clean -p {package}",
                escaped(target)
            )
        }
        VerificationError::LaneViolation { unit_key } => format!(
            "crab: LaneViolation: invalid lane for {}: check the unit receipt",
            unit_key.digest().to_hex()
        ),
        VerificationError::Unavailable(file) => format!(
            "crab: ReceiptMissing: missing or invalid unit receipt for {}: rebuild the workspace",
            escaped(file)
        ),
    }
}

pub(super) fn build_command_receipt(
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
    .with_ignored_wrappers(req.ignored_wrappers.clone())
}

fn write_contained_command_receipt(
    req: &CargoRequest,
    receipt: &Receipt<Saved>,
) -> Result<(), PathBuf> {
    let file_name = format!("{}.json", req.request_digest.digest().to_hex());
    let destination = req.receipts_dir.join(&file_name);
    let receipts =
        open_contained_receipts_dir(&req.receipts_dir).map_err(|_| destination.clone())?;
    write_canonical_json_in(&receipts, &file_name, &destination, receipt)
}

pub(super) fn persist_command_receipt(
    req: &CargoRequest,
    receipt: Receipt<Saved>,
    status: u8,
) -> io::Result<u8> {
    match write_contained_command_receipt(req, &receipt) {
        Ok(()) => Ok(status),
        Err(failed_path) => emit_receipt_write_failure(&failed_path, receipt),
    }
}

fn build_error_receipt(req: &CargoRequest, grants: &[Grant], started: Instant) -> Receipt<Saved> {
    let authority = platform::fs::authority_directory();
    let (policy_hex, revocations_label) =
        policy::compute_with_revocations(authority.as_deref(), grants)
            .unwrap_or_else(|_| (String::new(), String::from("unresolved")));
    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let timings = BTreeMap::from([(String::from("total_us"), elapsed_us)]);
    let receipt = Receipt::new(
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
    .with_exit_status(101)
    .with_ignored_wrappers(req.ignored_wrappers.clone());
    if policy_hex.is_empty() {
        receipt
    } else {
        receipt.with_policy(policy_hex)
    }
}

pub(super) fn finish_with_error(
    req: &CargoRequest,
    grants: &[Grant],
    started: Instant,
    failure: &CoordinatorFailure,
) -> io::Result<u8> {
    let receipt = build_error_receipt(req, grants, started);
    let receipt = if let CoordinatorFailure::StoreWriteFailed(path) = failure {
        let receipt = receipt.with_store_failure(path.to_string_lossy().into_owned());
        if path == &req.receipts_dir {
            return emit_error_with_receipt_fallback(failure, path, receipt);
        }
        receipt
    } else {
        receipt
    };
    match write_contained_command_receipt(req, &receipt) {
        Ok(()) if matches!(failure, CoordinatorFailure::StoreWriteFailed(_)) => {
            emit_failure_line(failure, &receipt)
        }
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
    emit_failure_line(
        failure,
        &receipt.with_receipt_write_failed(failed_path.to_string_lossy().into_owned()),
    )
}

fn emit_receipt_write_failure(failed_path: &Path, receipt: Receipt<Saved>) -> io::Result<u8> {
    let path = failed_path.to_string_lossy().into_owned();
    let receipt = receipt
        .with_store_failure(path.clone())
        .with_receipt_write_failed(path);
    emit_failure_line(
        &CoordinatorFailure::StoreWriteFailed(failed_path.to_path_buf()),
        &receipt,
    )
}

fn emit_failure_line(failure: &CoordinatorFailure, receipt: &Receipt<Saved>) -> io::Result<u8> {
    eprintln!("{}", failure.diagnostic());
    let line = canonical::to_line(receipt).map_err(io::Error::other)?;
    io::stderr().write_all(&line)?;
    Ok(101)
}
