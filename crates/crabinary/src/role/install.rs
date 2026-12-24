//! Pure helpers for finding and installing the pinned adapter library.

use std::ffi::CString;
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};

use receipt::digest::Digest;

use super::loader::LoadError;

pub(super) fn pin_directory() -> PathBuf {
    let rustup = std::env::var_os("RUSTUP_HOME").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".rustup"),
        PathBuf::from,
    );
    rustup.join("toolchains/1.100.1-x86_64-unknown-linux-gnu")
}

pub(super) fn driver_library() -> Option<PathBuf> {
    let directory = pin_directory().join("lib");
    let entries = fs::read_dir(directory).ok()?;
    entries.flatten().map(|entry| entry.path()).find(|path| {
        path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.starts_with("librustc_driver-") && name.ends_with(".so") && path.is_file()
        })
    })
}

pub(super) fn cstring(path: &Path) -> Result<CString, LoadError> {
    CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| LoadError::StoreWriteFailed(path.to_path_buf()))
}

pub(super) fn digest_of(bytes: &[u8]) -> String {
    Digest::of(bytes).to_hex()
}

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
        std::process::id()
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

pub(super) fn read_file(path: &Path) -> std::io::Result<(File, Vec<u8>)> {
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((file, bytes))
}
