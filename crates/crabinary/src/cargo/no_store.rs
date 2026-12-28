//! `--no-store` request locking, sibling sweeping, and coordinator adapter extraction (D46, D51).

use std::fs::{self, File};
use std::io::Read as _;
use std::path::{Path, PathBuf};

use platform::artifact::file_identity;
use platform::fs::ContainedDirectory;
use receipt::digest::Digest;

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
    request_dir: ContainedDirectory,
    adapter_copy: PathBuf,
}

impl NoStoreGuard {
    /// Sweeps unlocked sibling `no-store/*` directories, locks `<request_digest>/lock`,
    /// and extracts and verifies `<request_digest>/adapter/<digest>.<ext>` once (D46, D51).
    ///
    /// # Errors
    ///
    /// Returns [`NoStoreError`] if directory/lock setup fails or the extracted copy digest differs.
    pub fn prepare(
        target_dir: &Path,
        request_digest_hex: &str,
    ) -> Result<NoStoreGuard, NoStoreError> {
        let base_path = target_dir.join("crabinary").join("no-store");
        let no_store_dir = open_no_store_base(target_dir, &base_path)?;
        sweep_unlocked_siblings(&no_store_dir, request_digest_hex);
        let request_path = base_path.join(request_digest_hex);
        let request_dir = no_store_dir
            .ensure_child(request_digest_hex)
            .map_err(|_| NoStoreError::StoreWriteFailed(request_path.clone()))?;
        let lock_path = request_path.join("lock");
        let lock_file = request_dir
            .open_private_file("lock")
            .map_err(|_| NoStoreError::StoreWriteFailed(lock_path.clone()))?;
        lock_file
            .lock()
            .map_err(|_| NoStoreError::StoreWriteFailed(lock_path))?;
        request_dir.remove_children_except(Some("lock"));
        let adapter_copy = extract_verified_adapter(&request_dir, &request_path)?;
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
        self.request_dir.remove_children_except(Some("lock"));
    }
}

fn open_no_store_base(
    target_dir: &Path,
    base_path: &Path,
) -> Result<ContainedDirectory, NoStoreError> {
    let crabinary_path = target_dir.join("crabinary");
    let root = ContainedDirectory::open_root(target_dir)
        .map_err(|_| NoStoreError::StoreWriteFailed(base_path.to_path_buf()))?;
    let crabinary_dir = root
        .ensure_shared_child("crabinary")
        .map_err(|_| NoStoreError::StoreWriteFailed(crabinary_path))?;
    crabinary_dir
        .ensure_child("no-store")
        .map_err(|_| NoStoreError::StoreWriteFailed(base_path.to_path_buf()))
}

fn sweep_unlocked_siblings(no_store_dir: &ContainedDirectory, active_name: &str) {
    let Ok(names) = no_store_dir.child_directory_names() else {
        return;
    };
    for name in names {
        if name != active_name {
            sweep_one_sibling(no_store_dir, &name);
        }
    }
}

fn sweep_one_sibling(no_store_dir: &ContainedDirectory, name: &str) {
    let Ok(sibling) = no_store_dir.open_child(name) else {
        return;
    };
    let Ok(lock_file) = sibling.open_private_file("lock") else {
        return;
    };
    if lock_file.try_lock().is_ok() {
        sibling.remove_children_except(Some("lock"));
    }
}

fn extract_verified_adapter(
    request_dir: &ContainedDirectory,
    request_path: &Path,
) -> Result<PathBuf, NoStoreError> {
    let file_name = format!(
        "{}{}",
        crate::ADAPTER_DIGEST,
        platform::artifact::DYNAMIC_LIBRARY_EXTENSION
    );
    let copy_path = request_path.join("adapter").join(&file_name);
    let adapter_dir = request_dir
        .ensure_child("adapter")
        .map_err(|_| NoStoreError::StoreWriteFailed(copy_path.clone()))?;
    let mut file = adapter_dir
        .write_atomic_file(&file_name, crate::ADAPTER_BYTES)
        .map_err(|_| NoStoreError::StoreWriteFailed(copy_path.clone()))?;
    let mut read_back = Vec::new();
    file.read_to_end(&mut read_back)
        .map_err(|_| NoStoreError::AdapterDamaged)?;
    if Digest::of(&read_back).to_hex() != crate::ADAPTER_DIGEST {
        adapter_dir.remove_children_except(None);
        return Err(NoStoreError::AdapterDamaged);
    }
    verify_copy_path_identity(&file, &copy_path)?;
    Ok(copy_path)
}

fn verify_copy_path_identity(file: &File, copy_path: &Path) -> Result<(), NoStoreError> {
    let open_meta = file
        .metadata()
        .map_err(|_| NoStoreError::StoreWriteFailed(copy_path.to_path_buf()))?;
    let path_meta = fs::symlink_metadata(copy_path)
        .map_err(|_| NoStoreError::StoreWriteFailed(copy_path.to_path_buf()))?;
    if path_meta.file_type().is_symlink() {
        return Err(NoStoreError::StoreWriteFailed(copy_path.to_path_buf()));
    }
    let same = file_identity(&open_meta).ok() == file_identity(&path_meta).ok();
    if !same {
        return Err(NoStoreError::StoreWriteFailed(copy_path.to_path_buf()));
    }
    Ok(())
}
