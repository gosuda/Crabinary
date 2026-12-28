//! S1 compiler-role unit receipt and `(st_dev, st_ino)` output index persistence (D19, D45, D51).

mod discover;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use platform::fs::ContainedDirectory;
use receipt::canonical;
use receipt::capability::{Capability, Uses, generate_named_capability};
use receipt::keys::Pin;
use receipt::lane::{FrontLane, GenerationLane, LaneReason};
use receipt::mac::KEY_LEN;
use receipt::receipt::{Receipt, ReceiptId, ReceiptOutput, UnitMetadata};
use receipt::snapshot::{Saved, Snapshot};

use super::env::request_policy;
use super::state::RoleState;
use crate::cargo_1_101;
use crate::compiler_1_101::{self, CompilerUnitFacts};
use crate::receipt_auth::{
    OUTPUT_INDEX_DOMAIN, UNIT_RECEIPT_DOMAIN, load_role_key, open_contained_receipts_dir,
    write_record_tag,
};
use crate::receipt_io::{OutputIndexEntry, index_entry_name};
use discover::{IndexedOutput, hash_and_stat_outputs, snapshot_source_inputs};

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
    /// Normalized compiler output, input, LTO, debuginfo, and linker facts from the compiler adapter.
    pub facts: &'a CompilerUnitFacts,
    /// Wall-clock compile duration in microseconds.
    pub elapsed_us: u64,
}

/// Whether this compiler invocation should persist a coordinated unit receipt.
#[must_use]
pub fn should_persist(args: &[OsString]) -> bool {
    if std::env::var_os("CRABINARY_REPORT_FD").is_some() {
        return false;
    }
    let has_receipts_dir = std::env::var_os("CRABINARY_RECEIPTS").is_some_and(|v| !v.is_empty());
    has_receipts_dir && !compiler_1_101::is_query_invocation(args)
}

/// Persists the unit receipt and output index entries under `CRABINARY_RECEIPTS`.
///
/// # Errors
///
/// Returns the failed destination path if writing or syncing any receipt, index entry, or MAC fails.
pub fn persist(attempt: &UnitAttempt<'_>) -> Result<(), PathBuf> {
    let Some(receipts_os) = std::env::var_os("CRABINARY_RECEIPTS").filter(|val| !val.is_empty())
    else {
        return Ok(());
    };
    let raw_receipts = PathBuf::from(receipts_os);
    let receipts_dir = absolutize_against_cwd(&raw_receipts);
    let auth_key = load_role_key().map_err(|()| receipts_dir.clone())?;
    let target_dir = receipts_dir.parent().and_then(Path::parent);
    let indexed = hash_and_stat_outputs(&attempt.facts.output_paths, target_dir, &receipts_dir)?;
    let inputs = snapshot_source_inputs(
        &attempt.facts.source_paths,
        attempt.state.observed_sources(),
    );
    let receipt =
        build_unit_receipt(attempt, inputs, &indexed).ok_or_else(|| receipts_dir.clone())?;
    let contained = open_contained_receipts_dir(&receipts_dir).map_err(|_| receipts_dir.clone())?;
    persist_authenticated_unit_receipt(
        &receipts_dir,
        &contained,
        attempt.state.unit_key(),
        &receipt,
        auth_key.as_ref(),
    )?;
    write_output_index_entries(
        &receipts_dir,
        &contained,
        &receipt,
        attempt.state.unit_key(),
        &indexed,
        auth_key.as_ref(),
    )
}

fn absolutize_against_cwd(path: &Path) -> PathBuf {
    if path.is_absolute() {
        return path.to_path_buf();
    }
    platform::process::working_directory().map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path))
}

fn persist_authenticated_unit_receipt(
    receipts_dir: &Path,
    contained: &ContainedDirectory,
    unit_key: receipt::keys::UnitKey,
    receipt: &Receipt<Saved>,
    auth_key: Option<&[u8; KEY_LEN]>,
) -> Result<(), PathBuf> {
    let file_name = format!("{}.json", unit_key.digest().to_hex());
    let dest_path = receipts_dir.join(&file_name);
    let bytes = canonical::to_vec(receipt).map_err(|_| dest_path.clone())?;
    let _ = contained
        .write_atomic_file(&file_name, &bytes)
        .map_err(|_| dest_path.clone())?;
    if let Some(key) = auth_key {
        let auth_units = contained
            .ensure_child("auth")
            .and_then(|auth| auth.ensure_child("units"))
            .map_err(|_| dest_path.clone())?;
        write_record_tag(&auth_units, &file_name, UNIT_RECEIPT_DOMAIN, &bytes, key)
            .map_err(|_| dest_path)?;
    }
    Ok(())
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
    let linked_stdlib = attempt.state.standard_library().map(<[String]>::to_vec);
    let meta = build_unit_metadata(
        attempt.args,
        attempt.facts,
        &generation,
        indexed,
        linked_stdlib,
    );
    let grants = Uses::new(attempt.state.sorted_used_grants());
    let mut store_hits = attempt.state.store_hits().to_vec();
    store_hits.sort();
    store_hits.dedup();
    let timings = BTreeMap::from([(String::from("compile_us"), attempt.elapsed_us)]);
    let receipt = Receipt::new(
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
    .with_unit_metadata(meta);
    if matches!(attempt.origin, ReferenceOrigin::Restart(_))
        && let Some(path) =
            std::env::var_os("CRABINARY_STORE_FAILURE").filter(|value| !value.is_empty())
    {
        return Some(receipt.with_store_failure(path.to_string_lossy().into_owned()));
    }
    Some(receipt)
}

fn build_unit_metadata(
    args: &[OsString],
    facts: &CompilerUnitFacts,
    generation: &GenerationLane,
    indexed: &[IndexedOutput],
    standard_library: Option<Vec<String>>,
) -> UnitMetadata {
    let (lto_req, lto_perf) = match facts.requested_lto {
        Some(req) => (
            Some(req.as_str().to_owned()),
            Some(req.performed(generation).as_str().to_owned()),
        ),
        None => (None, None),
    };
    let debug = (matches!(generation, GenerationLane::ProductCode)
        && facts.asks_more_than_line_tables)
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
    UnitMetadata {
        debug,
        linker: Some(facts.selected_linker.clone()),
        lto: lto_perf,
        lto_requested: lto_req,
        manifest_dir: env_nonempty("CARGO_MANIFEST_DIR"),
        outputs: Some(outputs),
        package: cargo_package_pair(),
        policy: request_policy(),
        profile,
        standard_library,
        target: facts.crate_name.clone(),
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
    contained: &ContainedDirectory,
    receipt: &Receipt<Saved>,
    unit_key: receipt::keys::UnitKey,
    indexed: &[IndexedOutput],
    auth_key: Option<&[u8; KEY_LEN]>,
) -> Result<(), PathBuf> {
    let outputs_base = receipts_dir.join("outputs");
    let outputs_dir = contained
        .ensure_child("outputs")
        .map_err(|_| outputs_base.clone())?;
    let auth_outputs = match auth_key {
        Some(_) => Some(
            contained
                .ensure_child("auth")
                .and_then(|auth| auth.ensure_child("outputs"))
                .map_err(|_| outputs_base.clone())?,
        ),
        None => None,
    };
    for (idx, item) in indexed.iter().enumerate() {
        write_single_output_entry(
            &outputs_base,
            &outputs_dir,
            auth_outputs.as_ref().zip(auth_key),
            receipt,
            unit_key,
            (idx, item),
        )?;
    }
    Ok(())
}

fn write_single_output_entry(
    outputs_base: &Path,
    outputs_dir: &ContainedDirectory,
    auth: Option<(&ContainedDirectory, &[u8; KEY_LEN])>,
    receipt: &Receipt<Saved>,
    unit_key: receipt::keys::UnitKey,
    indexed_pair: (usize, &IndexedOutput),
) -> Result<(), PathBuf> {
    let (idx, item) = indexed_pair;
    let entry = OutputIndexEntry {
        digest: item.digest,
        manifest_dir: receipt.manifest_dir().unwrap_or_default().to_owned(),
        package: receipt.package().unwrap_or_default().to_owned(),
        path: item.relative_path.clone(),
        target: receipt.target().unwrap_or_default().to_owned(),
        unit_key,
    };
    let file_name = item.identity.map_or_else(
        || format!("copy-{}-{idx}", item.digest.to_hex()),
        index_entry_name,
    );
    let entry_path = outputs_base.join(&file_name);
    let bytes = canonical::to_vec(&entry).map_err(|_| entry_path.clone())?;
    let _ = outputs_dir
        .write_atomic_file(&file_name, &bytes)
        .map_err(|_| entry_path.clone())?;
    if let Some((tag_dir, key)) = auth {
        write_record_tag(tag_dir, &file_name, OUTPUT_INDEX_DOMAIN, &bytes, key)
            .map_err(|_| entry_path)?;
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

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use crate::cargo_1_101::extract_unit_profile;

    fn test_harness(values: &[&str]) -> bool {
        let args: Vec<_> = values.iter().map(OsString::from).collect();
        extract_unit_profile(String::from("test"), &args).test
    }

    fn check_cargo_test_unit_forms() {
        assert!(test_harness(&["--test"]));
        assert!(test_harness(&["--cfg", "test"]));
        assert!(test_harness(&["--cfg=test"]));
        assert!(!test_harness(&["--cfg", "feature=\"test\""]));
        assert!(!test_harness(&["--check-cfg", "cfg(docsrs,test)"]));
        assert!(!test_harness(&["--emit=dep-info,link"]));
    }

    #[test]
    fn a_cargo_test_or_bench_target_is_a_test_unit() {
        check_cargo_test_unit_forms();
    }
}
