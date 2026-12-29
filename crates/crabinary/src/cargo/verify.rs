//! D21 / D51 authenticated unit receipt and `(st_dev, st_ino)` output index verification.

mod index;

use std::collections::BTreeSet;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};

use platform::fs::{ContainedDirectory, is_owned_by_effective_user};
use receipt::capability::{Capability, Uses};
use receipt::digest::Digest;
use receipt::grant::Binding;
use receipt::keys::UnitKey;
use receipt::lane::{FrontLane, GenerationLane, LaneReason};
use receipt::mac::KEY_LEN;
use receipt::receipt::{Receipt, UnitProfile};
use receipt::snapshot::{Saved, Snapshot};

use crate::cargo_1_101::ReportedArtifact;
use index::{
    ReceiptAuthTree, load_authenticated_unit_receipt, match_output_key,
    verify_neighbor_output_digest,
};

type FileDigestPair<'a> = (&'a str, Digest);

/// Open read-only handle and verified bytes of a build output retained across runtime execution.
pub(crate) struct VerifiedArtifactFile {
    pub(crate) path: PathBuf,
    pub(crate) file: File,
    pub(crate) bytes: Vec<u8>,
}

/// Aggregated unit facts verified across all reported artifacts of one Cargo run.
pub(crate) struct VerifiedUnits {
    pub(crate) unit_keys: Vec<UnitKey>,
    pub(crate) inputs: Vec<Snapshot<Saved>>,
    pub(crate) lanes: Option<(FrontLane, GenerationLane)>,
    pub(crate) grants: Uses,
    pub(crate) store_hits: Vec<Digest>,
    pub(crate) executable_files: Vec<VerifiedArtifactFile>,
}

pub(super) enum VerificationError {
    IndexEntry { path: String, package: String },
    PackageIdentity { path: String },
    UnitReceipt { package: String, target: String },
    LaneViolation { unit_key: UnitKey },
    Unavailable(String),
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

pub(super) struct ExpectedArtifact<'a> {
    pub(super) pkg: &'a str,
    pub(super) manifest_dir: &'a Path,
    pub(super) target: &'a str,
    pub(super) policy: &'a str,
    pub(super) profile: &'a str,
}

impl ExpectedArtifact<'_> {
    fn missing_index(&self, path: &str) -> VerificationError {
        VerificationError::IndexEntry {
            path: path.to_owned(),
            package: self.pkg.to_owned(),
        }
    }

    fn missing_receipt(&self) -> VerificationError {
        VerificationError::UnitReceipt {
            package: self.pkg.to_owned(),
            target: self.target.to_owned(),
        }
    }
}

/// Validates every normalized unit artifact against authenticated `<receipts_dir>/outputs/` and `<unit_key>.json`.
pub(super) fn verify_artifacts(
    artifacts: &[ReportedArtifact],
    receipts_dir: &Path,
    auth_key: &[u8; KEY_LEN],
    expected_policy: &str,
    request_profile: &str,
) -> Result<VerifiedUnits, VerificationError> {
    let mut acc = VerifyAccumulator::default();
    if artifacts.is_empty() {
        return acc
            .finish(receipts_dir)
            .map_err(VerificationError::Unavailable);
    }
    let first_label = first_artifact_label(&artifacts[0]);
    let tree = open_receipt_auth_tree(receipts_dir, auth_key, &first_label)
        .map_err(VerificationError::Unavailable)?;
    for artifact in artifacts {
        let (unit_key, receipt, files) =
            verify_single_artifact(artifact, &tree, expected_policy, request_profile)?;
        acc.push(unit_key, &receipt, files);
    }
    acc.finish(receipts_dir)
        .map_err(VerificationError::Unavailable)
}

fn first_artifact_label(artifact: &ReportedArtifact) -> String {
    artifact
        .filenames
        .first()
        .cloned()
        .unwrap_or_else(|| artifact.manifest_path.clone())
}

fn open_receipt_auth_tree<'a>(
    receipts_dir: &Path,
    auth_key: &'a [u8; KEY_LEN],
    err_label: &str,
) -> Result<ReceiptAuthTree<'a>, String> {
    let root = ContainedDirectory::open_existing_owner_writable(receipts_dir)
        .map_err(|_| err_label.to_owned())?;
    let outputs = root
        .open_child("outputs")
        .map_err(|_| err_label.to_owned())?;
    let auth = root.open_child("auth").map_err(|_| err_label.to_owned())?;
    let auth_units = auth.open_child("units").map_err(|_| err_label.to_owned())?;
    let auth_outputs = auth
        .open_child("outputs")
        .map_err(|_| err_label.to_owned())?;
    Ok(ReceiptAuthTree {
        root,
        outputs,
        auth_units,
        auth_outputs,
        key: auth_key,
    })
}

fn verify_single_artifact(
    artifact: &ReportedArtifact,
    tree: &ReceiptAuthTree<'_>,
    expected_policy: &str,
    request_profile: &str,
) -> Result<(UnitKey, Receipt<Saved>, Vec<VerifiedArtifactFile>), VerificationError> {
    let first = artifact
        .filenames
        .first()
        .ok_or_else(|| VerificationError::Unavailable(artifact.manifest_path.clone()))?;
    let expected = ExpectedArtifact {
        pkg: artifact
            .package
            .as_deref()
            .ok_or_else(|| VerificationError::PackageIdentity {
                path: first.clone(),
            })?,
        manifest_dir: artifact
            .manifest_dir
            .as_deref()
            .ok_or_else(|| VerificationError::Unavailable(first.clone()))?,
        target: artifact.target_name.as_str(),
        policy: expected_policy,
        profile: request_profile,
    };
    let (unit_key, file_digests, files) = resolve_artifact_files(artifact, tree, &expected)?;
    let missing = |_| expected.missing_receipt();
    let receipt = load_authenticated_unit_receipt(tree, unit_key, first).map_err(missing)?;
    if !matches!(receipt.front(), Some(FrontLane::ReferenceFront { .. })) {
        return Err(VerificationError::LaneViolation { unit_key });
    }
    validate_receipt_metadata(&receipt, artifact, &expected, &file_digests).map_err(missing)?;
    Ok((unit_key, receipt, files))
}

fn resolve_artifact_files<'a>(
    artifact: &'a ReportedArtifact,
    tree: &ReceiptAuthTree<'_>,
    expected: &ExpectedArtifact<'_>,
) -> Result<(UnitKey, Vec<FileDigestPair<'a>>, Vec<VerifiedArtifactFile>), VerificationError> {
    let mut resolved_key: Option<UnitKey> = None;
    let mut file_digests = Vec::with_capacity(artifact.filenames.len());
    let mut retained_files = Vec::new();
    for file_str in &artifact.filenames {
        let (key, digest, retained) =
            resolve_output_unit_key(Path::new(file_str), file_str, tree, expected)?;
        if resolved_key.is_some_and(|prev| prev != key) {
            return Err(expected.missing_index(file_str));
        }
        resolved_key = Some(key);
        file_digests.push((file_str.as_str(), digest));
        retained_files.extend(retained);
    }
    let unit_key = resolved_key.ok_or_else(|| expected.missing_index(&artifact.manifest_path))?;
    Ok((unit_key, file_digests, retained_files))
}

fn resolve_output_unit_key(
    file_path: &Path,
    display_name: &str,
    tree: &ReceiptAuthTree<'_>,
    expected: &ExpectedArtifact<'_>,
) -> Result<(UnitKey, Digest, Option<VerifiedArtifactFile>), VerificationError> {
    if !fs::symlink_metadata(file_path)
        .is_ok_and(|m| !m.file_type().is_symlink() && is_owned_by_effective_user(&m))
    {
        return Err(expected.missing_index(display_name));
    }
    let mut file =
        platform::fs::open_library(file_path).map_err(|_| expected.missing_index(display_name))?;
    let meta = file
        .metadata()
        .map_err(|_| expected.missing_index(display_name))?;
    if !is_owned_by_effective_user(&meta) {
        return Err(expected.missing_index(display_name));
    }
    let (actual_digest, runtime_bytes) =
        read_output(file_path, &mut file).map_err(|_| expected.missing_index(display_name))?;
    let key = match_output_key(&meta, tree, actual_digest, expected, display_name)?;
    let retained = runtime_bytes.map(|bytes| VerifiedArtifactFile {
        path: file_path.to_path_buf(),
        file,
        bytes,
    });
    Ok((key, actual_digest, retained))
}

fn read_output(file_path: &Path, mut reader: impl Read) -> io::Result<(Digest, Option<Vec<u8>>)> {
    if matches!(
        file_path.extension().and_then(|ext| ext.to_str()),
        Some("rlib" | "rmeta" | "d" | "pdb")
    ) {
        return Ok((Digest::from_reader(reader)?, None));
    }
    let mut bytes = Vec::new();
    reader.read_to_end(&mut bytes)?;
    Ok((Digest::of(&bytes), Some(bytes)))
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

pub(super) fn paths_equivalent(left: &Path, right: &Path) -> bool {
    if left == right {
        return true;
    }
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(canon_left), Ok(canon_right)) => canon_left == canon_right,
        _ => false,
    }
}

/// Verifies whether `bytes` (at `meta`) match an active-key authenticated output-index entry in `receipts_dir`.
#[must_use]
pub(crate) fn is_authenticated_neighbor_output(
    receipts_dir: &Path,
    auth_key: &[u8; KEY_LEN],
    meta: &fs::Metadata,
    bytes: &[u8],
) -> bool {
    let Ok(tree) = open_receipt_auth_tree(receipts_dir, auth_key, "") else {
        return false;
    };
    verify_neighbor_output_digest(&tree, meta, Digest::of(bytes))
}

#[cfg(test)]
mod tests {
    use super::{Digest, Path, Read, io, read_output};

    struct Stream<'a>(&'a [u8]);

    impl Read for Stream<'_> {
        fn read(&mut self, buf: &mut [u8]) -> io::Result<usize> {
            self.0.read(buf)
        }

        fn read_to_end(&mut self, _: &mut Vec<u8>) -> io::Result<usize> {
            Err(io::Error::other("unexpected whole-file read"))
        }
    }

    #[test]
    fn non_runtime_outputs_stream_through_the_last_byte() -> io::Result<()> {
        check_streamed_outputs()
    }

    fn check_streamed_outputs() -> io::Result<()> {
        let mut bytes = vec![0; 64 * 1024];
        bytes.push(1);
        let digest = Digest::of(&bytes);
        for name in ["lib.rlib", "lib.rmeta", "app.d", "app.pdb"] {
            let output = read_output(Path::new(name), Stream(&bytes))?;
            assert_eq!(output, (digest, None));
        }
        Ok(())
    }

    #[test]
    fn runtime_outputs_keep_the_exact_hashed_bytes() -> io::Result<()> {
        check_runtime_outputs()
    }

    fn check_runtime_outputs() -> io::Result<()> {
        let bytes = b"code\0and data\xff".as_slice();
        for name in ["app", "app.exe", "lib.so", "lib.rlib.backup"] {
            let (digest, retained) = read_output(Path::new(name), bytes)?;
            assert_eq!(digest, Digest::of(bytes));
            assert_eq!(retained.as_deref(), Some(bytes));
        }
        Ok(())
    }
}
