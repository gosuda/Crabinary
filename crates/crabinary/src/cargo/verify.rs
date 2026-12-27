//! D21 / D51 unit receipt and `(st_dev, st_ino)` output index verification over normalized artifact facts.

use std::collections::BTreeSet;
use std::fs::{self, File, Metadata};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use platform::artifact::file_identity;
use receipt::canonical;
use receipt::capability::{Capability, Uses};
use receipt::digest::Digest;
use receipt::grant::Binding;
use receipt::keys::UnitKey;
use receipt::lane::{FrontLane, GenerationLane, LaneReason};
use receipt::receipt::{Receipt, ReceiptId, UnitProfile};
use receipt::snapshot::{Saved, Snapshot};

use crate::cargo_1_101::ReportedArtifact;
use crate::receipt_io::{OutputIndexEntry, index_entry_name};

type FileDigestPair<'a> = (&'a str, Digest);

/// Open read-only handle to a verified build output retained across runtime execution.
pub(crate) struct VerifiedArtifactFile {
    /// Reported artifact path from Cargo's build stream.
    pub(crate) path: PathBuf,
    /// Verified open file description pinned for runtime execution.
    pub(crate) file: File,
}

/// Aggregated unit facts verified across all reported artifacts of one Cargo run.
pub(crate) struct VerifiedUnits {
    /// Ordered distinct `UnitKey`s of all units in the request.
    pub(crate) unit_keys: Vec<UnitKey>,
    /// Sorted distinct non-secret input snapshots across all units.
    pub(crate) inputs: Vec<Snapshot<Saved>>,
    /// Representative front and generation lanes (`None` when zero units ran).
    pub(crate) lanes: Option<(FrontLane, GenerationLane)>,
    /// Union of used grants across all units (including `fresh` units, D51).
    pub(crate) grants: Uses,
    /// Sorted distinct store hit digests across all units.
    pub(crate) store_hits: Vec<Digest>,
    /// Retained open handles for verified runtime artifacts.
    pub(crate) executable_files: Vec<VerifiedArtifactFile>,
}

#[derive(Default)]
struct VerifyAccumulator {
    unit_keys: Vec<UnitKey>,
    seen_keys: BTreeSet<UnitKey>,
    all_inputs: BTreeSet<(String, Digest)>,
    raw_grants: Vec<(Capability, Binding)>,
    all_hits: BTreeSet<Digest>,
    fallback_generation: Option<GenerationLane>,
    executable_files: Vec<VerifiedArtifactFile>,
}

impl VerifyAccumulator {
    fn push(
        &mut self,
        unit_key: UnitKey,
        receipt: &Receipt<Saved>,
        files: Vec<VerifiedArtifactFile>,
    ) {
        if self.seen_keys.insert(unit_key) {
            self.unit_keys.push(unit_key);
        }
        for snap in receipt.inputs() {
            self.all_inputs
                .insert((snap.path().to_owned(), snap.digest()));
        }
        self.raw_grants
            .extend_from_slice(receipt.grants().as_slice());
        self.all_hits.extend(receipt.store_hits().iter().copied());
        if self.fallback_generation.is_none()
            && let Some(gen_lane @ GenerationLane::ReferenceCode { .. }) = receipt.generation()
        {
            self.fallback_generation = Some(gen_lane.clone());
        }
        self.executable_files.extend(files);
    }

    fn finish(self, receipts_dir: &Path) -> Result<VerifiedUnits, String> {
        let lanes = if self.unit_keys.is_empty() {
            None
        } else {
            let reason = LaneReason::new("s1").ok_or_else(|| receipts_dir.display().to_string())?;
            let generation = self
                .fallback_generation
                .unwrap_or(GenerationLane::ProductCode);
            Some((FrontLane::ReferenceFront { reason }, generation))
        };
        let inputs = self
            .all_inputs
            .into_iter()
            .map(|(path, digest)| Snapshot::new(path, digest))
            .collect();
        Ok(VerifiedUnits {
            unit_keys: self.unit_keys,
            inputs,
            lanes,
            grants: Uses::new(self.raw_grants),
            store_hits: self.all_hits.into_iter().collect(),
            executable_files: self.executable_files,
        })
    }
}

struct ExpectedArtifact<'a> {
    pkg: &'a str,
    manifest_dir: &'a Path,
    target: &'a str,
    policy: &'a str,
    profile: &'a str,
}

/// Validates every normalized unit artifact against `<receipts_dir>/outputs/` and `<unit_key>.json`.
///
/// # Errors
///
/// Returns the offending file path string on any `ReceiptMissing` condition (D21, D51).
pub(crate) fn verify_artifacts(
    artifacts: &[ReportedArtifact],
    receipts_dir: &Path,
    expected_policy: &str,
    request_profile: &str,
) -> Result<VerifiedUnits, String> {
    let mut acc = VerifyAccumulator::default();
    for artifact in artifacts {
        let (unit_key, receipt, files) =
            verify_single_artifact(artifact, receipts_dir, expected_policy, request_profile)?;
        acc.push(unit_key, &receipt, files);
    }
    acc.finish(receipts_dir)
}

fn verify_single_artifact(
    artifact: &ReportedArtifact,
    receipts_dir: &Path,
    expected_policy: &str,
    request_profile: &str,
) -> Result<(UnitKey, Receipt<Saved>, Vec<VerifiedArtifactFile>), String> {
    let first = artifact
        .filenames
        .first()
        .ok_or_else(|| artifact.manifest_path.clone())?;
    let expected = ExpectedArtifact {
        pkg: artifact.package.as_deref().ok_or_else(|| first.clone())?,
        manifest_dir: artifact
            .manifest_dir
            .as_deref()
            .ok_or_else(|| first.clone())?,
        target: artifact.target_name.as_str(),
        policy: expected_policy,
        profile: request_profile,
    };
    let (unit_key, file_digests, files) =
        resolve_artifact_files(artifact, receipts_dir, &expected)?;
    let receipt = load_canonical_unit_receipt(receipts_dir, unit_key, first)?;
    validate_receipt_metadata(&receipt, artifact, &expected, &file_digests)?;
    Ok((unit_key, receipt, files))
}

fn resolve_artifact_files<'a>(
    artifact: &'a ReportedArtifact,
    receipts_dir: &Path,
    expected: &ExpectedArtifact<'_>,
) -> Result<(UnitKey, Vec<FileDigestPair<'a>>, Vec<VerifiedArtifactFile>), String> {
    let mut resolved_key: Option<UnitKey> = None;
    let mut file_digests = Vec::with_capacity(artifact.filenames.len());
    let mut retained_files = Vec::new();
    for file_str in &artifact.filenames {
        let (key, digest, retained) =
            resolve_output_unit_key(Path::new(file_str), file_str, receipts_dir, expected)?;
        if resolved_key.is_some_and(|prev| prev != key) {
            return Err(file_str.clone());
        }
        resolved_key = Some(key);
        file_digests.push((file_str.as_str(), digest));
        retained_files.extend(retained);
    }
    let unit_key = resolved_key.ok_or_else(|| artifact.manifest_path.clone())?;
    Ok((unit_key, file_digests, retained_files))
}

fn resolve_output_unit_key(
    file_path: &Path,
    display_name: &str,
    receipts_dir: &Path,
    expected: &ExpectedArtifact<'_>,
) -> Result<(UnitKey, Digest, Option<VerifiedArtifactFile>), String> {
    let mut file = platform::fs::open_library(file_path).map_err(|_| display_name.to_owned())?;
    let meta = file.metadata().map_err(|_| display_name.to_owned())?;
    platform::fs::ensure_trusted_artifact(file_path, &meta).map_err(|_| display_name.to_owned())?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|_| display_name.to_owned())?;
    let actual_digest = Digest::of(&bytes);
    let key = match_output_key(&meta, receipts_dir, actual_digest, expected, display_name)?;
    let retained = retain_runtime_handle(file_path).then(|| VerifiedArtifactFile {
        path: file_path.to_path_buf(),
        file,
    });
    Ok((key, actual_digest, retained))
}

fn retain_runtime_handle(file_path: &Path) -> bool {
    !matches!(
        file_path.extension().and_then(|ext| ext.to_str()),
        Some("rlib" | "rmeta" | "d" | "pdb")
    )
}

fn match_output_key(
    meta: &Metadata,
    receipts_dir: &Path,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
    display_name: &str,
) -> Result<UnitKey, String> {
    let outputs_dir = receipts_dir.join("outputs");
    if let Ok(identity) = file_identity(meta) {
        let direct_path = outputs_dir.join(index_entry_name(identity));
        if direct_path.exists() {
            let entry = read_index_entry(&direct_path).ok_or_else(|| display_name.to_owned())?;
            return (entry.digest == actual_digest)
                .then_some(entry.unit_key)
                .ok_or_else(|| display_name.to_owned());
        }
    }
    lookup_copied_output(
        receipts_dir,
        &outputs_dir,
        actual_digest,
        expected,
        display_name,
    )
}

fn lookup_copied_output(
    receipts_dir: &Path,
    outputs_dir: &Path,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
    display_name: &str,
) -> Result<UnitKey, String> {
    let entries = fs::read_dir(outputs_dir).map_err(|_| display_name.to_owned())?;
    let mut matched = BTreeSet::new();
    for item in entries.flatten() {
        let path = item.path();
        if is_temp_or_non_file(&path) {
            continue;
        }
        if let Some(unit_key) =
            match_copied_index_file(&path, receipts_dir, actual_digest, expected, display_name)?
        {
            matched.insert(unit_key);
        }
    }
    (matched.len() == 1)
        .then(|| matched.into_iter().next())
        .flatten()
        .ok_or_else(|| display_name.to_owned())
}

fn match_copied_index_file(
    index_path: &Path,
    receipts_dir: &Path,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
    display_name: &str,
) -> Result<Option<UnitKey>, String> {
    let entry = read_index_entry(index_path).ok_or_else(|| display_name.to_owned())?;
    if !entry_matches_copy(&entry, actual_digest, expected) {
        return Ok(None);
    }
    let receipt = load_canonical_unit_receipt(receipts_dir, entry.unit_key, display_name)?;
    Ok((receipt.policy() == Some(expected.policy)).then_some(entry.unit_key))
}

fn is_temp_or_non_file(path: &Path) -> bool {
    !path.is_file()
        || path
            .file_name()
            .and_then(|n| n.to_str())
            .is_some_and(|name| name.starts_with(".tmp-"))
}

fn entry_matches_copy(
    entry: &OutputIndexEntry,
    actual_digest: Digest,
    expected: &ExpectedArtifact<'_>,
) -> bool {
    entry.digest == actual_digest
        && entry.package == expected.pkg
        && entry.target == expected.target
        && paths_equivalent(Path::new(&entry.manifest_dir), expected.manifest_dir)
}

fn read_index_entry(path: &Path) -> Option<OutputIndexEntry> {
    let bytes = fs::read(path).ok()?;
    let entry: OutputIndexEntry = canonical::from_slice(&bytes).ok()?;
    (canonical::to_vec(&entry).ok().as_deref() == Some(bytes.as_slice())).then_some(entry)
}

fn load_canonical_unit_receipt(
    receipts_dir: &Path,
    unit_key: UnitKey,
    fallback_file: &str,
) -> Result<Receipt<Saved>, String> {
    let path = receipts_dir.join(format!("{}.json", unit_key.digest().to_hex()));
    let bytes = fs::read(&path).map_err(|_| fallback_file.to_owned())?;
    let receipt: Receipt<Saved> =
        canonical::from_slice(&bytes).map_err(|_| fallback_file.to_owned())?;
    let canonical_bytes = canonical::to_vec(&receipt).map_err(|_| fallback_file.to_owned())?;
    if canonical_bytes != bytes || receipt.id() != (ReceiptId::Unit { unit_key }) {
        return Err(fallback_file.to_owned());
    }
    Ok(receipt)
}

fn validate_receipt_metadata(
    receipt: &Receipt<Saved>,
    artifact: &ReportedArtifact,
    expected: &ExpectedArtifact<'_>,
    file_digests: &[FileDigestPair<'_>],
) -> Result<(), String> {
    let first_file = file_digests[0].0;
    if !identity_fields_match(receipt, expected) {
        return Err(first_file.to_owned());
    }
    let Some(profile) = receipt.profile() else {
        return Err(first_file.to_owned());
    };
    if !profile_matches(profile, expected.profile, artifact) {
        return Err(first_file.to_owned());
    }
    validate_output_digests(receipt, file_digests, first_file)
}

fn identity_fields_match(receipt: &Receipt<Saved>, expected: &ExpectedArtifact<'_>) -> bool {
    receipt.policy() == Some(expected.policy)
        && receipt.package() == Some(expected.pkg)
        && receipt.target() == Some(expected.target)
        && receipt
            .manifest_dir()
            .is_some_and(|dir| paths_equivalent(Path::new(dir), expected.manifest_dir))
}

fn validate_output_digests(
    receipt: &Receipt<Saved>,
    file_digests: &[FileDigestPair<'_>],
    first_file: &str,
) -> Result<(), String> {
    let Some(recorded_outputs) = receipt.outputs() else {
        return Err(first_file.to_owned());
    };
    for (file_str, digest) in file_digests {
        if !recorded_outputs.iter().any(|out| out.digest == *digest) {
            return Err((*file_str).to_owned());
        }
    }
    Ok(())
}

fn profile_matches(
    unit_profile: &UnitProfile,
    request_profile: &str,
    artifact: &ReportedArtifact,
) -> bool {
    profile_family(&unit_profile.name) == profile_family(request_profile)
        && unit_profile.opt_level == artifact.opt_level
        && unit_profile.debuginfo == artifact.debuginfo
        && unit_profile.test == artifact.test
}

fn profile_family(name: &str) -> &str {
    match name {
        "dev" | "test" => "dev",
        "release" | "bench" => "release",
        other => other,
    }
}

fn paths_equivalent(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(canon_left), Ok(canon_right)) => canon_left == canon_right,
        _ => false,
    }
}
