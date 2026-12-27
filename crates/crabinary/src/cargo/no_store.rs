//! `--no-store` request locking, sibling sweeping, and coordinator adapter extraction (D46, D51).

use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use receipt::digest::Digest;

use crate::authority_host::PLATFORM_AUTHORITY_HOST;
use crate::receipt_io::write_atomic_bytes;
use receipt::revoke::AuthorityHost as _;

/// Typed failure while preparing `<target_dir>/crabinary/no-store/<request_digest>`.
#[derive(Debug)]
pub enum NoStoreError {
    /// Extracted adapter copy failed SHA-256 verification.
    AdapterDamaged,
    /// Directory creation, lock acquisition, or adapter extraction failed.
    StoreWriteFailed(PathBuf),
}

/// Active `--no-store` request directory guard holding the exclusive `lock` descriptor (D51).
pub struct NoStoreGuard {
    _lock_file: File,
    request_dir: PathBuf,
    adapter_copy: PathBuf,
}

impl NoStoreGuard {
    /// Sweeps unlocked sibling `no-store/*` directories, locks `<request_digest>/lock`,
    /// and extracts and verifies `<request_digest>/adapter/<digest>.so` once (D46, D51).
    ///
    /// # Errors
    ///
    /// Returns [`NoStoreError`] if directory/lock setup fails or the extracted copy digest differs.
    pub fn prepare(
        target_dir: &Path,
        request_digest_hex: &str,
    ) -> Result<NoStoreGuard, NoStoreError> {
        let base_dir = target_dir.join("crabinary").join("no-store");
        fs::create_dir_all(&base_dir)
            .map_err(|_| NoStoreError::StoreWriteFailed(base_dir.clone()))?;
        sweep_unlocked_siblings(&base_dir, request_digest_hex);
        let request_dir = base_dir.join(request_digest_hex);
        fs::create_dir_all(&request_dir)
            .map_err(|_| NoStoreError::StoreWriteFailed(request_dir.clone()))?;
        let lock_path = request_dir.join("lock");
        let lock_file = open_lock_file(&lock_path)
            .map_err(|_| NoStoreError::StoreWriteFailed(lock_path.clone()))?;
        lock_file
            .lock()
            .map_err(|_| NoStoreError::StoreWriteFailed(lock_path))?;
        let adapter_copy = extract_verified_adapter(&request_dir)?;
        Ok(NoStoreGuard {
            _lock_file: lock_file,
            request_dir,
            adapter_copy,
        })
    }

    /// Path to the verified coordinator adapter copy passed in `CRABINARY_ADAPTER_COPY`.
    #[must_use]
    pub fn adapter_copy(&self) -> &Path {
        &self.adapter_copy
    }
}

impl Drop for NoStoreGuard {
    fn drop(&mut self) {
        remove_non_lock_children(&self.request_dir);
    }
}

fn open_lock_file(lock_path: &Path) -> std::io::Result<File> {
    PLATFORM_AUTHORITY_HOST.open_private_update_file(lock_path)
}

fn sweep_unlocked_siblings(base_dir: &Path, active_name: &str) {
    let Ok(entries) = fs::read_dir(base_dir) else {
        return;
    };
    for entry in entries.flatten() {
        let path = entry.path();
        if !path.is_dir() {
            continue;
        }
        if path.file_name().and_then(|n| n.to_str()) == Some(active_name) {
            continue;
        }
        let lock_path = path.join("lock");
        let Ok(lock_file) = open_lock_file(&lock_path) else {
            continue;
        };
        if lock_file.try_lock().is_ok() {
            remove_non_lock_children(&path);
        }
    }
}

fn remove_non_lock_children(dir: &Path) {
    let Ok(entries) = fs::read_dir(dir) else {
        return;
    };
    for entry in entries.flatten() {
        let child = entry.path();
        if child.file_name().and_then(|n| n.to_str()) == Some("lock") {
            continue;
        }
        if child.is_dir() {
            let _ = fs::remove_dir_all(&child);
        } else {
            let _ = fs::remove_file(&child);
        }
    }
}

#[cfg(unix)]
fn extract_verified_adapter(request_dir: &Path) -> Result<PathBuf, NoStoreError> {
    let adapter_dir = request_dir.join("adapter");
    let copy_path = adapter_dir.join(format!(
        "{}{}",
        crate::ADAPTER_DIGEST,
        platform::artifact::DYNAMIC_LIBRARY_EXTENSION
    ));
    write_atomic_bytes(&copy_path, crate::ADAPTER_BYTES).map_err(NoStoreError::StoreWriteFailed)?;
    let mut file = File::open(&copy_path).map_err(|_| NoStoreError::AdapterDamaged)?;
    let mut read_back = Vec::new();
    file.read_to_end(&mut read_back)
        .map_err(|_| NoStoreError::AdapterDamaged)?;
    if Digest::of(&read_back).to_hex() != crate::ADAPTER_DIGEST {
        let _ = fs::remove_dir_all(&adapter_dir);
        return Err(NoStoreError::AdapterDamaged);
    }
    Ok(copy_path)
}

#[cfg(not(unix))]
fn extract_verified_adapter(request_dir: &Path) -> Result<PathBuf, NoStoreError> {
    let _ = (request_dir, write_atomic_bytes, Digest::of);
    Err(NoStoreError::AdapterDamaged)
}
