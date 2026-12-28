//! Safe file verification and replacement helpers for the embedded adapter library (D24, D51).

use std::ffi::c_int;
use std::fs::{self, File};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use platform::fs::ContainedDirectory;
use receipt::digest::Digest;

/// Specific cause of an [`LoadError::AdapterDamaged`] failure (D51).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterDamageKind {
    /// Embedded SHA-256 digest mismatch.
    Digest,
    /// Dynamic library or symbol load failure, or missing coordinator copy.
    Load,
}

impl AdapterDamageKind {
    /// Report subtype string for `CRABINARY_REPORT_FD` error records.
    #[must_use]
    pub const fn subtype(self) -> &'static str {
        match self {
            AdapterDamageKind::Digest => "digest",
            AdapterDamageKind::Load => "load",
        }
    }
}

/// Why the adapter could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// The pinned driver or adapter library failed digest or `dlopen` checks.
    AdapterDamaged(AdapterDamageKind),
    /// A store path could not be written.
    StoreWriteFailed(PathBuf),
    /// The store directory could not be resolved.
    StoreMissing,
}

impl LoadError {
    /// Formats the D31 diagnostic line for standard error.
    #[must_use]
    pub fn diagnostic(&self) -> String {
        let (kind, action) = match self {
            LoadError::AdapterDamaged(_) => ("AdapterDamaged", "check the pinned toolchain"),
            LoadError::StoreWriteFailed(_) => ("StoreWriteFailed", "check store permissions"),
            LoadError::StoreMissing => ("StoreWriteFailed", "set CRABINARY_STORE or HOME"),
        };
        format!("crab: {kind}: {self}: {action}")
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::AdapterDamaged(_) => formatter.write_str("adapter digest or load failure"),
            LoadError::StoreWriteFailed(path) => {
                write!(formatter, "store write failed: {}", path.display())
            }
            LoadError::StoreMissing => formatter.write_str("store directory is unavailable"),
        }
    }
}

impl std::error::Error for LoadError {}

pub(super) fn create_private_temp_file(root: &Path) -> Option<File> {
    static STDERR_NONCE: AtomicU64 = AtomicU64::new(0);
    let pid = platform::process::current_process_id();
    for _ in 0..64 {
        let seq = STDERR_NONCE.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(".crab-stderr-{pid}-{seq}.tmp"));
        if let Some(file) = super::loader::try_open_private_temp(&path) {
            return Some(file);
        }
    }
    None
}
pub(super) fn hash_file(path: &Path) -> std::io::Result<(File, Digest)> {
    let mut file = platform::fs::open_library(path)?;
    let digest = Digest::from_reader(&mut file)?;
    Ok((file, digest))
}

#[cfg(unix)]
fn open_verified_adapter_file(
    adapter_dir: &ContainedDirectory,
    file_name: &str,
) -> std::io::Result<(File, Digest)> {
    let mut file = adapter_dir.open_readonly_file(file_name)?;
    let digest = Digest::from_reader(&mut file)?;
    Ok((file, digest))
}

#[cfg(not(unix))]
fn open_verified_adapter_file(
    adapter_dir: &ContainedDirectory,
    file_name: &str,
) -> std::io::Result<(File, Digest)> {
    hash_file(&adapter_dir.path().join(file_name))
}

fn resolve_adapter_dirs(
    store_root: &Path,
) -> Result<(ContainedDirectory, ContainedDirectory, PathBuf), LoadError> {
    let store = ContainedDirectory::open_root(store_root)
        .map_err(|_| LoadError::StoreWriteFailed(store_root.to_path_buf()))?;
    let meta = fs::symlink_metadata(store_root)
        .map_err(|_| LoadError::StoreWriteFailed(store_root.to_path_buf()))?;
    if platform::fs::is_owner_only_writable(&meta) {
        let dir_path = store_root.join("adapter");
        let dir = store
            .ensure_owner_writable_child("adapter")
            .map_err(|_| LoadError::StoreWriteFailed(dir_path.clone()))?;
        let locks = store
            .ensure_owner_writable_child("locks")
            .map_err(|_| LoadError::StoreWriteFailed(store_root.join("locks")))?;
        return Ok((dir, locks, dir_path));
    }
    let sub = crate::receipt_auth::user_cache_subdir_name();
    let user_cache = store
        .ensure_child(&sub)
        .map_err(|_| LoadError::StoreWriteFailed(store_root.join(&sub)))?;
    let dir_path = store_root.join(&sub).join("adapter");
    let dir = user_cache
        .ensure_child("adapter")
        .map_err(|_| LoadError::StoreWriteFailed(dir_path.clone()))?;
    let locks = user_cache
        .ensure_child("locks")
        .map_err(|_| LoadError::StoreWriteFailed(store_root.join(&sub).join("locks")))?;
    Ok((dir, locks, dir_path))
}

fn lock_and_repair_adapter(
    adapter_dir: &ContainedDirectory,
    locks_dir: &ContainedDirectory,
    file_name: &str,
    report_path: &Path,
) -> Result<File, LoadError> {
    let lock = locks_dir
        .open_private_file("adapter.lock")
        .map_err(|_| LoadError::StoreWriteFailed(report_path.to_path_buf()))?;
    lock.lock()
        .map_err(|_| LoadError::StoreWriteFailed(report_path.to_path_buf()))?;
    if let Ok((file, digest)) = open_verified_adapter_file(adapter_dir, file_name) {
        if digest.to_hex() == crate::ADAPTER_DIGEST {
            return Ok(file);
        }
        drop(file);
    }
    let _ = adapter_dir
        .write_atomic_file(file_name, crate::ADAPTER_BYTES)
        .map_err(|_| LoadError::StoreWriteFailed(report_path.to_path_buf()))?;
    let (file, digest) = open_verified_adapter_file(adapter_dir, file_name)
        .map_err(|_| LoadError::StoreWriteFailed(report_path.to_path_buf()))?;
    if digest.to_hex() != crate::ADAPTER_DIGEST {
        drop(file);
        return Err(LoadError::AdapterDamaged(AdapterDamageKind::Digest));
    }
    Ok(file)
}

pub(super) fn verified_store_adapter(store_root: &Path) -> Result<File, LoadError> {
    let (adapter_dir, locks_dir, dir_path) = resolve_adapter_dirs(store_root)?;
    let file_name = format!(
        "{}{}",
        crate::ADAPTER_DIGEST,
        platform::artifact::DYNAMIC_LIBRARY_EXTENSION
    );
    if let Ok((file, digest)) = open_verified_adapter_file(&adapter_dir, &file_name) {
        if digest.to_hex() == crate::ADAPTER_DIGEST {
            return Ok(file);
        }
        drop(file);
    }
    let report_path = dir_path.join(&file_name);
    lock_and_repair_adapter(&adapter_dir, &locks_dir, &file_name, &report_path)
}

#[cfg(unix)]
/// Writes `bytes` to an open file descriptor `fd` without taking ownership or closing `fd` (D24).
///
/// # Errors
///
/// Returns an I/O error if `fd` is negative or `libc::write` fails.
pub fn write_descriptor(fd: c_int, bytes: &[u8]) -> std::io::Result<()> {
    if fd < 0 {
        return Err(std::io::Error::from_raw_os_error(libc::EBADF));
    }
    let mut written = 0;
    while written < bytes.len() {
        written += super::loader::write_chunk(fd, &bytes[written..])?;
    }
    Ok(())
}

#[cfg(windows)]
/// Windows has no inherited Unix report descriptor.
///
/// # Errors
///
/// Always returns `Unsupported`.
pub fn write_descriptor(fd: c_int, bytes: &[u8]) -> std::io::Result<()> {
    let _ = (fd, bytes);
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "raw descriptor reporting is only supported on Unix hosts",
    ))
}
