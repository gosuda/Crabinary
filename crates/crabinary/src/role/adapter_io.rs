//! Safe file verification and replacement helpers for the embedded adapter library (D24, D51).

#[cfg(unix)]
use std::fs::{self, File};
#[cfg(unix)]
use std::io::{Read as _, Write as _};
#[cfg(unix)]
use std::path::Path;
use std::path::PathBuf;

#[cfg(unix)]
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

#[cfg(unix)]
pub(super) fn driver_library() -> Option<PathBuf> {
    let directory = platform::host::pin_directory().join("lib");
    let entries = fs::read_dir(directory).ok()?;
    let prefix = platform::artifact::pinned_driver_prefix();
    entries.flatten().map(|entry| entry.path()).find(|path| {
        path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.starts_with(&prefix)
                && name.ends_with(platform::artifact::DYNAMIC_LIBRARY_EXTENSION)
                && path.is_file()
        })
    })
}

#[cfg(unix)]
pub(super) fn digest_of(bytes: &[u8]) -> String {
    Digest::of(bytes).to_hex()
}

#[cfg(unix)]
pub(super) fn write_replacement(path: &Path, bytes: &[u8]) -> Result<(), LoadError> {
    let parent = path
        .parent()
        .ok_or_else(|| LoadError::StoreWriteFailed(path.into()))?;
    fs::create_dir_all(parent).map_err(|_| LoadError::StoreWriteFailed(parent.into()))?;
    let temp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("adapter"),
        platform::process::current_process_id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
        return Err(LoadError::StoreWriteFailed(path.into()));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn read_file(path: &Path) -> std::io::Result<(File, Vec<u8>)> {
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((file, bytes))
}

#[cfg(unix)]
pub(super) fn open_adapter(path: &Path) -> Result<(File, Vec<u8>), LoadError> {
    match read_file(path) {
        Ok(result) => Ok(result),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_replacement(path, crate::ADAPTER_BYTES)?;
            read_file(path).map_err(|_| LoadError::StoreWriteFailed(path.into()))
        }
        Err(_) => Err(LoadError::StoreWriteFailed(path.into())),
    }
}
