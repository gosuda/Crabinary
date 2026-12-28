//! Atomic receipt persistence and `(st_dev, st_ino)` output index records (D51).

use std::fs::{self, File};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use platform::artifact::FileIdentity;
use receipt::canonical;
use receipt::digest::Digest;
use receipt::keys::UnitKey;
use serde::{Deserialize, Serialize};

static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);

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

/// Serializes `value` as canonical JSON (no trailing newline) and writes it atomically to `destination`.
///
/// # Errors
///
/// Returns the failed `destination` path when directory creation, temporary write, `fsync`, or rename fails.
pub fn write_canonical_json<T: Serialize>(destination: &Path, value: &T) -> Result<(), PathBuf> {
    let bytes = canonical::to_vec(value).map_err(|_| destination.to_path_buf())?;
    write_atomic_bytes(destination, &bytes)
}

/// Writes `bytes` to `destination` via a new temporary sibling file, `sync_all`, and atomic rename (D51).
///
/// Preserves any existing file at `destination` on failure and removes any incomplete temporary file.
///
/// # Errors
///
/// Returns `destination` as a [`PathBuf`] on failure.
pub fn write_atomic_bytes(destination: &Path, bytes: &[u8]) -> Result<(), PathBuf> {
    let parent = destination
        .parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .ok_or_else(|| destination.to_path_buf())?;
    fs::create_dir_all(parent).map_err(|_| destination.to_path_buf())?;
    let (mut file, temp_path) =
        create_sibling_temp(parent, destination).ok_or_else(|| destination.to_path_buf())?;
    if write_and_sync(&mut file, bytes).is_err() {
        drop(file);
        let _ = fs::remove_file(&temp_path);
        return Err(destination.to_path_buf());
    }
    drop(file);
    if fs::rename(&temp_path, destination).is_err() {
        let _ = fs::remove_file(&temp_path);
        return Err(destination.to_path_buf());
    }
    Ok(())
}

fn write_and_sync(file: &mut File, bytes: &[u8]) -> std::io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

fn create_sibling_temp(parent: &Path, destination: &Path) -> Option<(File, PathBuf)> {
    let base = destination
        .file_name()
        .and_then(|name| name.to_str())
        .unwrap_or("receipt");
    let pid = platform::process::current_process_id();
    for _ in 0..64 {
        let seq = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let candidate = parent.join(format!(".tmp-{base}-{pid}-{seq}"));
        if let Ok(file) = File::options()
            .write(true)
            .create_new(true)
            .open(&candidate)
        {
            return Some((file, candidate));
        }
    }
    None
}
