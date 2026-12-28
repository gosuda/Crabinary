//! Contained canonical JSON persistence and `(st_dev, st_ino)` output index records (D51).

use std::path::{Path, PathBuf};

use platform::artifact::FileIdentity;
use platform::fs::ContainedDirectory;
use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::UnitKey;
use serde::{Deserialize, Serialize};

/// One `<CRABINARY_RECEIPTS>/outputs/<st_dev>-<st_ino>` index entry written by the compiler role (D51).
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct OutputIndexEntry {
    /// SHA-256 digest of the output file bytes.
    pub digest: Digest,
    /// `CARGO_MANIFEST_DIR` of the compiled unit.
    pub manifest_dir: String,
    /// `<CARGO_PKG_NAME>@<CARGO_PKG_VERSION>` of the compiled unit.
    pub package: String,
    /// Output path relative to `<target_dir>` when inside `<target_dir>`, else full path.
    pub path: String,
    /// Crate name from `--crate-name`.
    pub target: String,
    /// Launch `UnitKey` of the compiled unit.
    pub unit_key: UnitKey,
}

/// Formats the decimal `(st_dev, st_ino)` file name of an output index entry (D51).
#[must_use]
pub fn index_entry_name(identity: FileIdentity) -> String {
    format!("{}-{}", identity.device(), identity.node())
}

/// Serializes `value` as canonical JSON (no trailing newline) and writes `file_name` atomically
/// inside the verified [`ContainedDirectory`] `dir` (D51).
///
/// # Errors
///
/// Returns `destination` as a [`PathBuf`] when canonical serialization or contained atomic write fails.
pub fn write_canonical_json_in<T: Serialize>(
    dir: &ContainedDirectory,
    file_name: &str,
    destination: &Path,
    value: &T,
) -> Result<(), PathBuf> {
    let bytes = canonical::to_vec(value).map_err(|_| destination.to_path_buf())?;
    let _ = dir
        .write_atomic_file(file_name, &bytes)
        .map_err(|_| destination.to_path_buf())?;
    Ok(())
}
