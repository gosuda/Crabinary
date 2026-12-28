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
use super::super::verify::VerifiedUnits;
use crate::policy;
use crate::receipt_auth::ensure_private_receipts_tree;
use crate::receipt_io::write_contained_canonical_json;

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
    ReceiptMissing(String),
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
            CoordinatorFailure::RevokedAfterExecution => String::from(
                "crab: EffectFailed: used grant was revoked during runtime execution: rerun the command",
            ),
            CoordinatorFailure::StdoutForwardFailed(cause) => format!(
                "crab: EffectFailed: stdout forwarding failed ({cause}): check standard output"
            ),
        }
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
}

pub(super) fn persist_command_receipt(
    req: &CargoRequest,
    receipt: Receipt<Saved>,
    status: u8,
) -> io::Result<u8> {
    match write_command_receipt_contained(req, &receipt) {
        Ok(()) => Ok(status),
        Err(failed_path) => emit_receipt_write_failure(&failed_path, receipt),
    }
}

fn write_command_receipt_contained(
    req: &CargoRequest,
    receipt: &Receipt<Saved>,
) -> Result<(), PathBuf> {
    let file_name = format!("{}.json", req.request_digest.digest().to_hex());
    let destination = req.receipts_dir.join(&file_name);
    let contained = ensure_private_receipts_tree(&req.target_dir, &req.receipts_dir, None)
        .map_err(|_| destination.clone())?;
    write_contained_canonical_json(&contained, &file_name, &destination, receipt)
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
    .with_exit_status(101);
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
    match write_command_receipt_contained(req, &receipt) {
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
