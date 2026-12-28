//! Safe file verification and replacement helpers for the embedded adapter library (D24, D51).

use std::ffi::c_int;
use std::fs::{self, File};
use std::io::Write as _;
use std::path::Path;
use std::path::PathBuf;
use std::sync::atomic::{AtomicU64, Ordering};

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

fn write_replacement(path: &Path, bytes: &[u8]) -> Result<(), LoadError> {
    let parent = path
        .parent()
        .ok_or_else(|| LoadError::StoreWriteFailed(path.into()))?;
    fs::create_dir_all(parent).map_err(|_| LoadError::StoreWriteFailed(parent.into()))?;
    let (temp, mut file) =
        create_temporary(parent).map_err(|_| LoadError::StoreWriteFailed(path.into()))?;
    let result = (|| -> std::io::Result<()> {
        file.write_all(bytes)?;
        file.sync_all()?;
        drop(file);
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
        if !path.is_file() {
            return Err(LoadError::StoreWriteFailed(path.into()));
        }
    }
    Ok(())
}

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

fn create_temporary(parent: &Path) -> std::io::Result<(PathBuf, File)> {
    let pid = platform::process::current_process_id();
    for sequence in 0..64 {
        let path = parent.join(format!(".adapter-{pid}-{sequence}.tmp"));
        match File::create_new(&path) {
            Ok(file) => return Ok((path, file)),
            Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
            Err(error) => return Err(error),
        }
    }
    Err(std::io::ErrorKind::AlreadyExists.into())
}

pub(super) fn hash_file(path: &Path) -> std::io::Result<(File, Digest)> {
    let mut file = platform::fs::open_library(path)?;
    let digest = Digest::from_reader(&mut file)?;
    Ok((file, digest))
}

fn open_adapter(path: &Path) -> Result<(File, Digest), LoadError> {
    match hash_file(path) {
        Ok(result) => Ok(result),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_replacement(path, crate::ADAPTER_BYTES)?;
            hash_file(path).map_err(|_| LoadError::StoreWriteFailed(path.into()))
        }
        Err(_) => Err(LoadError::StoreWriteFailed(path.into())),
    }
}

pub(super) fn verified_adapter(path: &Path) -> Result<File, LoadError> {
    let (file, digest) = open_adapter(path)?;
    if digest.to_hex() != crate::ADAPTER_DIGEST {
        drop(file);
        write_replacement(path, crate::ADAPTER_BYTES)?;
        let (file, digest) =
            hash_file(path).map_err(|_| LoadError::StoreWriteFailed(path.into()))?;
        if digest.to_hex() != crate::ADAPTER_DIGEST {
            drop(file);
            return Err(LoadError::AdapterDamaged(AdapterDamageKind::Digest));
        }
        return Ok(file);
    }
    Ok(file)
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
