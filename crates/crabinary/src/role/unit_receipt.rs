//! S1 compiler-role unit receipt and `(st_dev, st_ino)` output index persistence (D19, D45, D51).

mod discover;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use receipt::capability::lto::lto_requested;
use receipt::capability::{Capability, Uses, generate_named_capability};
use receipt::keys::Pin;
use receipt::lane::{FrontLane, GenerationLane, LaneReason};
use receipt::receipt::{Receipt, ReceiptId, ReceiptOutput, UnitMetadata};
use receipt::snapshot::{Saved, Snapshot};

use super::env::{request_policy, target_of};
use super::state::RoleState;
use super::unit_args;
use crate::cargo_1_101;
use crate::receipt_io::{OutputIndexEntry, index_entry_name, write_canonical_json};
use discover::{
    IndexedOutput, collect_input_snapshots, discover_unit_outputs, hash_and_stat_outputs,
};

/// Why an unforced S1 compiler role selected `ReferenceCode` before or during analysis.
#[derive(Clone, Debug, Default)]
pub enum ReferenceOrigin {
    /// Started as `ProductCode` (or forced lane).
    #[default]
    None,
    /// `CRABINARY_RESTART=<capability>` was passed by the restarting role.
    Restart(Capability),
    /// A persisted `CapabilityMiss` record matched in `Store`.
    PersistedMiss(Capability),
    /// `--emit` named a reference-only output kind (`obj`, `asm`, `llvm-bc`, `llvm-ir`, `mir`).
    Preclassified(&'static str),
    /// Revocation authority failed closed under D20.
    AuthorityUnavailable,
}

/// Completed unit attempt facts consumed when writing the S1 unit receipt.
pub struct UnitAttempt<'a> {
    /// Original compiler role arguments (without `argv[0]`).
    pub args: &'a [OsString],
    /// Embedded toolchain pin.
    pub pin: Pin,
    /// Effective generation lane byte (`0` = `ProductCode`, `1` = `ReferenceCode`).
    pub eff_lane: u8,
    /// Cause of `ReferenceCode` when `eff_lane != 0`.
    pub origin: &'a ReferenceOrigin,
    /// Final role callback state.
    pub state: &'a RoleState,
    /// Captured `rustc` stderr stream (for `--error-format=json` artifact paths).
    pub captured_stderr: &'a [u8],
    /// Wall-clock compile duration in microseconds.
    pub elapsed_us: u64,
}

/// Persists the unit receipt and output index entries when running under pinned Cargo (`CRABINARY_RECEIPTS` set).
///
/// # Errors
///
/// Returns the failed destination path if writing or syncing any receipt or index entry fails.
pub fn persist_if_needed(attempt: &UnitAttempt<'_>) -> Result<(), PathBuf> {
    if std::env::var_os("CRABINARY_REPORT_FD").is_some() {
        return Ok(());
    }
    let Some(receipts_os) = std::env::var_os("CRABINARY_RECEIPTS").filter(|val| !val.is_empty())
    else {
        return Ok(());
    };
    if unit_args::is_query_invocation(attempt.args) {
        return Ok(());
    }
    let receipts_dir = PathBuf::from(receipts_os);
    let target_dir = receipts_dir.parent().and_then(Path::parent);
    let cwd = platform::process::working_directory().unwrap_or_else(|_| PathBuf::from("."));
    let output_paths = discover_unit_outputs(
        attempt.args,
        &cwd,
        attempt.state.expected_outputs(),
        attempt.captured_stderr,
    );
    let indexed = hash_and_stat_outputs(&output_paths, target_dir, &receipts_dir)?;
    let inputs = collect_input_snapshots(attempt.args, &cwd, &output_paths);
    let receipt =
        build_unit_receipt(attempt, inputs, &indexed).ok_or_else(|| receipts_dir.clone())?;
    let receipt_path = receipts_dir.join(format!(
        "{}.json",
        attempt.state.unit_key().digest().to_hex()
    ));
    write_canonical_json(&receipt_path, &receipt)?;
    write_output_index_entries(&receipts_dir, &receipt, attempt.state.unit_key(), &indexed)
}

fn build_unit_receipt(
    attempt: &UnitAttempt<'_>,
    inputs: Vec<Snapshot<Saved>>,
    indexed: &[IndexedOutput],
) -> Option<Receipt<Saved>> {
    let front = FrontLane::ReferenceFront {
        reason: LaneReason::new("s1")?,
    };
    let generation = resolve_generation_lane(attempt.eff_lane, attempt.origin)?;
    let meta = build_unit_metadata(attempt.args, &generation, indexed);
    let grants = Uses::new(attempt.state.sorted_used_grants());
    let mut store_hits = attempt.state.store_hits().to_vec();
    store_hits.sort();
    store_hits.dedup();
    let timings = BTreeMap::from([(String::from("compile_us"), attempt.elapsed_us)]);
    Some(
        Receipt::new(
            ReceiptId::Unit {
                unit_key: attempt.state.unit_key(),
            },
            inputs,
            Some((front, generation)),
            grants,
            attempt.pin,
            store_hits,
            timings,
        )
        .with_unit_metadata(meta),
    )
}

fn compute_lto_pair(
    args: &[OsString],
    generation: &GenerationLane,
) -> (Option<String>, Option<String>) {
    if !unit_args::needs_codegen(args) {
        return (None, None);
    }
    let string_args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let req = lto_requested(&string_args);
    let perf = req.performed(generation);
    (
        Some(req.as_str().to_owned()),
        Some(perf.as_str().to_owned()),
    )
}

fn build_unit_metadata(
    args: &[OsString],
    generation: &GenerationLane,
    indexed: &[IndexedOutput],
) -> UnitMetadata {
    let (lto_req, lto_perf) = compute_lto_pair(args, generation);
    let effective_debuginfo = unit_args::unit_debuginfo(args);
    let debug = (matches!(generation, GenerationLane::ProductCode)
        && unit_args::asks_more_than_line_tables(&effective_debuginfo))
    .then(|| String::from("lines"));
    let profile_name = std::env::var("CRABINARY_PROFILE").unwrap_or_default();
    let profile = Some(cargo_1_101::extract_unit_profile(profile_name, args));
    let outputs = indexed
        .iter()
        .map(|item| ReceiptOutput {
            digest: item.digest,
            path: item.relative_path.clone(),
        })
        .collect();
    let target_triple = target_of(args);
    UnitMetadata {
        debug,
        linker: Some(unit_args::selected_linker(args)),
        lto: lto_perf,
        lto_requested: lto_req,
        manifest_dir: env_nonempty("CARGO_MANIFEST_DIR"),
        outputs: Some(outputs),
        package: cargo_package_pair(),
        policy: request_policy(),
        profile,
        standard_library: unit_args::linked_stdlib_rlibs(args, &target_triple),
        target: unit_args::crate_name(args),
    }
}

fn resolve_generation_lane(eff_lane: u8, origin: &ReferenceOrigin) -> Option<GenerationLane> {
    if eff_lane == 0 {
        return Some(GenerationLane::ProductCode);
    }
    let (reason_str, capability) = match origin {
        ReferenceOrigin::Restart(cap) => ("capability-miss", Some(cap.clone())),
        ReferenceOrigin::PersistedMiss(cap) => ("persisted-miss", Some(cap.clone())),
        ReferenceOrigin::Preclassified(kind) => (*kind, None),
        ReferenceOrigin::AuthorityUnavailable => ("authority-unavailable", None),
        ReferenceOrigin::None => ("capability-miss", Some(generate_named_capability("unwind"))),
    };
    let reason = LaneReason::new(reason_str).or_else(|| LaneReason::new("s1"))?;
    Some(GenerationLane::ReferenceCode { reason, capability })
}

fn write_output_index_entries(
    receipts_dir: &Path,
    receipt: &Receipt<Saved>,
    unit_key: receipt::keys::UnitKey,
    indexed: &[IndexedOutput],
) -> Result<(), PathBuf> {
    let package = receipt.package().unwrap_or_default().to_owned();
    let manifest_dir = receipt.manifest_dir().unwrap_or_default().to_owned();
    let target = receipt.target().unwrap_or_default().to_owned();
    let outputs_dir = receipts_dir.join("outputs");
    for (idx, item) in indexed.iter().enumerate() {
        let entry = OutputIndexEntry {
            digest: item.digest,
            manifest_dir: manifest_dir.clone(),
            package: package.clone(),
            path: item.relative_path.clone(),
            target: target.clone(),
            unit_key,
        };
        let file_name = item.identity.map_or_else(
            || format!("copy-{}-{idx}", item.digest.to_hex()),
            index_entry_name,
        );
        let entry_path = outputs_dir.join(file_name);
        write_canonical_json(&entry_path, &entry)?;
    }
    Ok(())
}

fn env_nonempty(name: &str) -> Option<String> {
    std::env::var(name).ok().filter(|val| !val.is_empty())
}

fn cargo_package_pair() -> Option<String> {
    let pkg = env_nonempty("CARGO_PKG_NAME")?;
    let ver = env_nonempty("CARGO_PKG_VERSION")?;
    Some(format!("{pkg}@{ver}"))
}
