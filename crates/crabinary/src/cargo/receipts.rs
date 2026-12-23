//! Receipt lookup and validation of Cargo outputs (D21, D51, S1 task 16).

mod authority;

pub use authority::used_grants_effective;

use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::digest::Digest;
use receipt::lane::FrontLane;
use receipt::receipt::{OutputFile, Receipt, ReceiptId};
use receipt::snapshot::Saved;
use serde::{Deserialize, Serialize};

use super::message::Artifact;

/// A missing or invalid unit receipt or output index entry.
pub enum ReceiptError {
    /// No output index entry names the file for the package.
    IndexEntry {
        /// The output path.
        path: PathBuf,
        /// The package identity.
        package: String,
    },
    /// The Cargo package id has no name and version.
    PackageIdentity {
        /// The output path.
        path: PathBuf,
    },
    /// The unit receipt is missing or invalid.
    UnitReceipt {
        /// The package identity.
        package: String,
        /// The Cargo target name.
        target: String,
    },
    /// The unit receipt names a lane that S1 forbids.
    LaneViolation {
        /// The unit key.
        unit_key: String,
    },
}

impl ReceiptError {
    /// The exact D50 diagnostic line for this error.
    #[must_use]
    pub fn diagnostic(&self) -> String {
        match self {
            ReceiptError::IndexEntry { path, package } => format!(
                "crab: ReceiptMissing: no index entry for {}: cargo clean -p {package}",
                path.display()
            ),
            ReceiptError::PackageIdentity { path } => format!(
                "crab: ReceiptMissing: no package identity for {}: check the compiler-artifact message",
                path.display()
            ),
            ReceiptError::UnitReceipt { package, target } => format!(
                "crab: ReceiptMissing: no valid unit receipt for {package} target {target}: cargo clean -p {package}"
            ),
            ReceiptError::LaneViolation { unit_key } => {
                format!("crab: LaneViolation: invalid lane for {unit_key}: check the unit receipt")
            }
        }
    }
}

#[derive(Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IndexEntry {
    digest: Digest,
    manifest_dir: String,
    package: String,
    path: String,
    target: String,
    unit_key: String,
}

/// Receipts directory together with the profile and policy being verified.
struct ReceiptContext<'a> {
    receipts: &'a Path,
    profile: &'a str,
    policy: &'a str,
}

fn nonempty_pair<'a>(name: &'a str, version: &'a str) -> Option<(&'a str, &'a str)> {
    (!name.is_empty() && !version.is_empty()).then_some((name, version))
}

fn package_parts(package_id: &str) -> Option<(&str, &str)> {
    let (url, fragment) = package_id.split_once('#')?;
    if let Some((name, version)) = fragment.rsplit_once('@') {
        return nonempty_pair(name, version);
    }
    let without_query = url.split('?').next().unwrap_or(url);
    let name = without_query.rsplit('/').next()?;
    nonempty_pair(name, fragment)
}

fn package_identity(package_id: &str) -> Option<String> {
    let (name, version) = package_parts(package_id)?;
    Some(format!("{name}@{version}"))
}

fn normalized_target(name: &str) -> String {
    name.replace('-', "_")
}

fn same_directory(left: &str, manifest_path: &str) -> bool {
    let Some(right) = Path::new(manifest_path).parent() else {
        return false;
    };
    let left = Path::new(left);
    match (left.canonicalize(), right.canonicalize()) {
        (Ok(left), Ok(right)) => left == right,
        _ => left == right,
    }
}

fn parse_entry(path: &Path) -> Option<IndexEntry> {
    let bytes = std::fs::read(path).ok()?;
    canonical::from_slice(&bytes).ok()
}

fn entry_path(receipts: &Path, file: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt as _;
    let meta = std::fs::metadata(file).ok()?;
    Some(
        receipts
            .join("outputs")
            .join(format!("{}-{}", meta.dev(), meta.ino())),
    )
}

fn index_matches(
    entry: &IndexEntry,
    package: &str,
    manifest_path: &str,
    target: &str,
    digest: Digest,
) -> bool {
    entry.digest == digest
        && entry.package == package
        && entry.target == target
        && same_directory(&entry.manifest_dir, manifest_path)
}

fn lookup_copy(
    receipts: &Path,
    package: &str,
    manifest_path: &str,
    target: &str,
    digest: Digest,
) -> Option<IndexEntry> {
    let directory = receipts.join("outputs");
    let entries = std::fs::read_dir(directory).ok()?;
    let mut matches = Vec::new();
    for entry in entries.flatten() {
        if entry.file_type().is_ok_and(|kind| kind.is_file())
            && let Some(parsed) = parse_entry(&entry.path())
            && index_matches(&parsed, package, manifest_path, target, digest)
        {
            matches.push(parsed);
        }
    }
    (matches.len() == 1).then(|| matches.remove(0))
}

fn missing_index(file: &Path, package: &str) -> ReceiptError {
    ReceiptError::IndexEntry {
        path: file.to_path_buf(),
        package: package.to_owned(),
    }
}

fn read_existing_entry(
    path: &Path,
    file: &Path,
    package: &str,
    manifest_path: &str,
    target: &str,
    digest: Digest,
) -> Result<Option<IndexEntry>, ReceiptError> {
    let bytes = match std::fs::read(path) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(_) => return Err(missing_index(file, package)),
    };
    let entry: IndexEntry =
        canonical::from_slice(&bytes).map_err(|_| missing_index(file, package))?;
    if !index_matches(&entry, package, manifest_path, target, digest) {
        return Err(missing_index(file, package));
    }
    Ok(Some(entry))
}

fn lookup_index(
    receipts: &Path,
    file: &Path,
    package: &str,
    manifest_path: &str,
    target: &str,
    digest: Digest,
) -> Result<Option<IndexEntry>, ReceiptError> {
    let Some(path) = entry_path(receipts, file) else {
        return Ok(lookup_copy(
            receipts,
            package,
            manifest_path,
            target,
            digest,
        ));
    };
    if let Some(entry) = read_existing_entry(&path, file, package, manifest_path, target, digest)? {
        return Ok(Some(entry));
    }
    Ok(lookup_copy(
        receipts,
        package,
        manifest_path,
        target,
        digest,
    ))
}

fn file_digest(path: &Path) -> Option<Digest> {
    let bytes = std::fs::read(path).ok()?;
    Some(Digest::of(&bytes))
}

fn check_profile(receipt: &Receipt<Saved>, artifact: &Artifact, profile: &str) -> bool {
    let Some(facts) = receipt.profile() else {
        return false;
    };
    facts.name() == profile
        && facts.opt_level() == artifact.opt_level
        && facts.debuginfo() == artifact.debuginfo
        && facts.test() == artifact.test
}

fn output_digests_match(receipt: &Receipt<Saved>, digests: &[Digest]) -> bool {
    let known: BTreeSet<Digest> = receipt.outputs().iter().map(OutputFile::digest).collect();
    digests.iter().all(|digest| known.contains(digest))
}

pub(super) fn parse_unit_receipt(bytes: &[u8]) -> Option<Receipt<Saved>> {
    let receipt: Receipt<Saved> = canonical::from_slice(bytes).ok()?;
    matches!(receipt.id(), ReceiptId::Unit { .. }).then_some(receipt)
}

fn load_unit_receipt(
    context: &ReceiptContext,
    unit_key: &str,
    artifact: &Artifact,
    package: &str,
) -> Result<Receipt<Saved>, ReceiptError> {
    let missing = || ReceiptError::UnitReceipt {
        package: package.to_owned(),
        target: artifact.target_name.clone(),
    };
    let path = context.receipts.join(format!("{unit_key}.json"));
    let bytes = std::fs::read(path).map_err(|_| missing())?;
    let Some(receipt) = parse_unit_receipt(&bytes) else {
        return Err(missing());
    };
    let ReceiptId::Unit { unit_key: id_key } = receipt.id() else {
        return Err(missing());
    };
    if id_key.digest().to_hex() != unit_key {
        return Err(missing());
    }
    if receipt.package() != Some(package) {
        return Err(missing());
    }
    let target = normalized_target(&artifact.target_name);
    if receipt.target() != Some(target.as_str()) {
        return Err(missing());
    }
    if receipt.policy() != Some(context.policy) {
        return Err(missing());
    }
    Ok(receipt)
}

fn validate_unit_receipt(
    context: &ReceiptContext,
    unit_key: &str,
    artifact: &Artifact,
    package: &str,
    digests: &[Digest],
) -> Result<(), ReceiptError> {
    let receipt = load_unit_receipt(context, unit_key, artifact, package)?;
    if !matches!(receipt.front(), Some(FrontLane::ReferenceFront { .. })) {
        return Err(ReceiptError::LaneViolation {
            unit_key: unit_key.to_owned(),
        });
    }
    let missing = || ReceiptError::UnitReceipt {
        package: package.to_owned(),
        target: artifact.target_name.clone(),
    };
    if !check_profile(&receipt, artifact, context.profile) {
        return Err(missing());
    }
    if !output_digests_match(&receipt, digests) {
        return Err(missing());
    }
    Ok(())
}

fn artifact_identity(artifact: &Artifact) -> Result<String, ReceiptError> {
    let first_path = artifact
        .filenames
        .first()
        .map_or_else(|| PathBuf::from(&artifact.manifest_path), PathBuf::from);
    package_identity(&artifact.package_id).map_or_else(
        || Err(ReceiptError::PackageIdentity { path: first_path }),
        Ok,
    )
}

fn file_entries(
    artifact: &Artifact,
    context: &ReceiptContext,
    package: &str,
) -> Result<(Vec<Digest>, BTreeSet<String>), ReceiptError> {
    let target = normalized_target(&artifact.target_name);
    let mut digests = Vec::new();
    let mut unit_keys = BTreeSet::new();
    for filename in &artifact.filenames {
        let path = PathBuf::from(filename);
        let Some(digest) = file_digest(&path) else {
            return Err(missing_index(&path, package));
        };
        let entry = lookup_index(
            context.receipts,
            &path,
            package,
            &artifact.manifest_path,
            &target,
            digest,
        )?
        .ok_or_else(|| missing_index(&path, package))?;
        unit_keys.insert(entry.unit_key);
        digests.push(digest);
    }
    Ok((digests, unit_keys))
}

fn single_unit_key(
    unit_keys: BTreeSet<String>,
    package: &str,
    target_name: &str,
) -> Result<String, ReceiptError> {
    let missing_receipt = || ReceiptError::UnitReceipt {
        package: package.to_owned(),
        target: target_name.to_owned(),
    };
    let mut keys = unit_keys.into_iter();
    let Some(unit_key) = keys.next() else {
        return Err(missing_receipt());
    };
    if keys.next().is_some() {
        return Err(missing_receipt());
    }
    Ok(unit_key)
}

fn verify_artifact(artifact: &Artifact, context: &ReceiptContext) -> Result<String, ReceiptError> {
    let package = artifact_identity(artifact)?;
    let (digests, unit_keys) = file_entries(artifact, context, &package)?;
    let unit_key = single_unit_key(unit_keys, &package, &artifact.target_name)?;
    validate_unit_receipt(context, &unit_key, artifact, &package, &digests)?;
    Ok(unit_key)
}

/// Verifies that each artifact has an index entry and a valid unit receipt.
///
/// # Errors
///
/// Returns a D51 receipt or lane error naming the affected file or unit.
pub fn verify(
    artifacts: &[Artifact],
    receipts: &Path,
    profile: &str,
    policy: &str,
) -> Result<BTreeSet<String>, ReceiptError> {
    let context = ReceiptContext {
        receipts,
        profile,
        policy,
    };
    let mut verified = BTreeSet::new();
    for artifact in artifacts {
        verified.insert(verify_artifact(artifact, &context)?);
    }
    Ok(verified)
}
