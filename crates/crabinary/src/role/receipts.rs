//! Unit receipts and output index entries written by the compiler role (D51).

mod outputs;
mod profile;

use std::collections::BTreeMap;
use std::ffi::OsString;
use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::capability::{Capability, Uses};
use receipt::digest::Digest;
use receipt::keys::{Pin, UnitKey};
use receipt::receipt::{Receipt, ReceiptId};
use receipt::snapshot::Saved;

use outputs::{
    arg_bytes, crate_name, lane_parts, linker_of, manifest_dir, output_files_with_digest,
    package_identity, should_record, source_snapshot, stdlib_rlibs, target_dir, write_atomic,
    write_index,
};
use profile::profile_facts;

/// A receipt or index write that failed at a named path.
pub struct RecordError {
    path: PathBuf,
}

pub(super) fn at(path: &Path) -> RecordError {
    RecordError {
        path: path.to_path_buf(),
    }
}

struct UnitContext<'a> {
    args: &'a [OsString],
    cwd: &'a Path,
    receipts: &'a Path,
    target_dir: &'a Path,
    crate_name: &'a str,
    package: &'a str,
    manifest_dir: &'a str,
    capability: Option<&'a Capability>,
    store_failure: Option<&'a str>,
    unit_key: UnitKey,
}

fn build_receipt(
    context: &UnitContext<'_>,
    lane: u8,
    elapsed_us: u64,
    outputs: Vec<receipt::receipt::OutputFile>,
    source: Option<receipt::snapshot::Snapshot<Saved>>,
) -> Result<Receipt<Saved>, RecordError> {
    let (front, generation) = lane_parts(lane, context.receipts, context.capability)?;
    let args_text: Vec<String> = context
        .args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    let requested = receipt::capability::lto_requested(&args_text);
    let performed = requested.performed(&generation);
    let pin_digest = Digest::from_hex(crate::PIN_DIGEST).map_err(|_| at(context.receipts))?;
    let mut timings = BTreeMap::new();
    timings.insert("elapsed_us".to_owned(), elapsed_us);
    let inputs = source.into_iter().collect();
    let receipt = Receipt::<Saved>::new(
        ReceiptId::Unit {
            unit_key: context.unit_key,
        },
        inputs,
        Some((front, generation)),
        Uses::default(),
        Pin::new(pin_digest),
        Vec::new(),
        timings,
    );
    let policy = match std::env::var("CRABINARY_REQUEST_POLICY") {
        Ok(value) if !value.is_empty() => value,
        _ => crate::policy::compute(&[]).map_err(|_| at(context.receipts))?,
    };
    let profile = profile_facts(context.args);
    let receipt = if profile.debuginfo() == "0" {
        receipt
    } else {
        receipt.with_debug("lines".to_owned())
    };
    let receipt = match context.store_failure {
        Some(path) => receipt.with_store_failure(path.to_owned()),
        None => receipt,
    };
    Ok(receipt
        .with_unit_identity(
            context.package.to_owned(),
            context.crate_name.to_owned(),
            profile,
        )
        .with_policy(policy)
        .with_lto(requested.as_str().to_owned(), performed.as_str().to_owned())
        .with_linker(linker_of(context.args))
        .with_stdlib(stdlib_rlibs())
        .with_outputs(outputs))
}

fn record_unit(context: &UnitContext<'_>, lane: u8, elapsed_us: u64) -> Result<(), RecordError> {
    let outputs = output_files_with_digest(context.args, context.cwd, context.target_dir)?;
    let source = source_snapshot(context.args, context.cwd)?;
    let receipt_outputs = outputs.iter().map(|(_, output)| output.clone()).collect();
    let receipt = build_receipt(context, lane, elapsed_us, receipt_outputs, source)?;
    let bytes = canonical::to_vec(&receipt).map_err(|_| at(context.receipts))?;
    let path = context
        .receipts
        .join(format!("{}.json", context.unit_key.digest().to_hex()));
    write_atomic(&path, &bytes)?;
    write_index(context, &outputs)
}

/// Computes the unit key for `args` under `pin`, if the current directory is available.
pub fn unit_key_of(args: &[OsString], pin: Pin) -> Option<UnitKey> {
    let cwd = std::env::current_dir().ok()?;
    let grants = Digest::of(crate::GRANTS);
    Some(store::s1_unit_key(
        &arg_bytes(args),
        &cwd,
        grants,
        pin.digest(),
    ))
}

/// Writes the unit receipt and output index entries of a succeeded role.
pub fn record(
    args: &[OsString],
    lane: u8,
    elapsed_us: u64,
    capability: Option<&Capability>,
    store_failure: Option<&str>,
) -> Result<(), RecordError> {
    let Some(receipts) = std::env::var_os("CRABINARY_RECEIPTS") else {
        return Ok(());
    };
    if !should_record(args) {
        return Ok(());
    }
    let receipts = PathBuf::from(receipts);
    let cwd = std::env::current_dir().map_err(|_| at(&receipts))?;
    let target = target_dir(&receipts, &cwd);
    let grants = Digest::of(crate::GRANTS);
    let pin = Digest::from_hex(crate::PIN_DIGEST).map_err(|_| at(&receipts))?;
    let unit_key = store::s1_unit_key(&arg_bytes(args), &cwd, grants, pin);
    let name = crate_name(args).unwrap_or_default();
    let package = package_identity(&receipts)?;
    let manifest = manifest_dir(&receipts)?;
    let context = UnitContext {
        args,
        cwd: &cwd,
        receipts: &receipts,
        target_dir: &target,
        crate_name: &name,
        package: &package,
        manifest_dir: &manifest,
        capability,
        store_failure,
        unit_key,
    };
    record_unit(&context, lane, elapsed_us)
}

/// Formats a failed receipt write as the D51 diagnostic for standard error.
pub fn diagnostic(error: &RecordError) -> String {
    format!(
        "crab: StoreWriteFailed: store write failed at {}: check free space and write access",
        error.path.display()
    )
}
