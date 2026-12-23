//! Verified record storage and atomic publication (S1 minimal store).
//!
//! Two record kinds exist: instance records keyed by an instance digest
//! and restart records keyed by `RecordKey::new(RecordKind::Restart,
//! unit_key.digest())`. A record file holds a kind tag, a payload length
//! and the payload, followed by the SHA-256 of all preceding bytes; a
//! read that fails either check is corrupt and is never served.
//! Publication writes a temporary file in the destination directory,
//! syncs it, and renames it over the destination in one atomic step. A
//! restart update additionally takes the exclusive per-key lock file
//! (separate from the record), re-reads and verifies the current
//! record under the lock, unions its entries with the new one, and
//! writes the sorted result back under the same lock. A failed lock,
//! read, write or rename leaves the previous record unchanged.
#![forbid(unsafe_code)]

/// Store errors naming the failed path and operation.
pub mod error;
/// Record kinds, the one key constructor and the S1 unit key.
pub mod key;
/// Capability-miss entries and the restart record encoding.
pub mod restart;

pub use error::StoreError;
pub use key::{RecordKey, RecordKind, s1_unit_key};
pub use restart::{CapabilityMiss, digest_of, sort_entries, sources_match};

use receipt::digest::Digest;
use std::fs::File;
use std::io::{Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

const MAGIC: &[u8; 5] = b"S1REC";
const HEADER_LEN: usize = 5 + 1 + 8;

/// The record store below one directory.
///
/// The directory is the value of `CRABINARY_STORE`, else
/// `$XDG_CACHE_HOME/crabinary/store`, else
/// `$HOME/.cache/crabinary/store` ([`Store::resolve_dir`]). Records live
/// below `instance/` and `restart/`; per-key lock files live below
/// `locks/` and are never the record file itself.
#[derive(Clone, Debug)]
pub struct Store {
    root: PathBuf,
}

impl Store {
    /// A store below `root`. Directories are created on publication.
    #[must_use]
    pub fn new(root: PathBuf) -> Store {
        Store { root }
    }

    /// The store root directory.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Resolves the store directory from the process environment.
    #[must_use]
    pub fn resolve_dir() -> Option<PathBuf> {
        let store = std::env::var_os("CRABINARY_STORE");
        let xdg_cache_home = std::env::var_os("XDG_CACHE_HOME");
        let home = std::env::var_os("HOME");
        resolve_dir_from(store.as_deref(), xdg_cache_home.as_deref(), home.as_deref())
    }

    /// A store at the resolved directory, if one resolves.
    #[must_use]
    pub fn resolved() -> Option<Store> {
        Store::resolve_dir().map(Store::new)
    }

    /// The verified payload bytes of `key`, or `None` when absent.
    ///
    /// # Errors
    ///
    /// The record is corrupt, or reading it fails other than by absence.
    pub fn read(&self, key: RecordKey) -> Result<Option<Vec<u8>>, StoreError> {
        read_verified(&self.record_path(key), key)
    }

    /// Publishes `bytes` as `key` by temporary file, sync and one atomic
    /// rename, under the per-key lock. An equal verified record already
    /// present is left untouched.
    ///
    /// # Errors
    ///
    /// Locking, creating, writing, syncing or renaming failed. The
    /// previous record, if any, is unchanged.
    pub fn publish(&self, key: RecordKey, bytes: &[u8]) -> Result<(), StoreError> {
        let _guard = self.lock_key(key)?;
        if matches!(self.read(key), Ok(Some(existing)) if existing == bytes) {
            return Ok(());
        }
        self.publish_locked(key, bytes)
    }

    /// The verified instance bytes stored under instance digest `digest`,
    /// or `None` when absent.
    ///
    /// # Errors
    ///
    /// The record is corrupt, or reading it fails other than by absence.
    pub fn read_instance(&self, digest: Digest) -> Result<Option<Vec<u8>>, StoreError> {
        self.read(RecordKey::new(RecordKind::Instance, digest))
    }

    /// Publishes instance `bytes` under instance digest `digest`.
    ///
    /// # Errors
    ///
    /// Locking, creating, writing, syncing or renaming failed.
    pub fn publish_instance(&self, digest: Digest, bytes: &[u8]) -> Result<(), StoreError> {
        self.publish(RecordKey::new(RecordKind::Instance, digest), bytes)
    }

    /// The verified restart entries of `key`, or `None` when absent.
    /// A corrupt record is an error, never an empty list.
    ///
    /// # Errors
    ///
    /// The key is not a restart key, the record is corrupt, an entry
    /// names another unit key, or reading fails other than by absence.
    pub fn read_restart(&self, key: RecordKey) -> Result<Option<Vec<CapabilityMiss>>, StoreError> {
        let path = self.restart_path(key)?;
        match read_verified(&path, key)? {
            None => Ok(None),
            Some(payload) => match restart::decode(&payload) {
                Some(entries)
                    if entries
                        .iter()
                        .all(|entry| entry.unit_key().digest() == key.digest()) =>
                {
                    Ok(Some(entries))
                }
                _ => Err(StoreError::Corrupt { path }),
            },
        }
    }

    /// Adds `entry` to the restart record of `key` and returns the
    /// merged sorted entries. The update holds the exclusive per-key
    /// lock from re-reading the current record to the atomic rename. An
    /// absent or corrupt current record unions with the empty list,
    /// leaving a verified record holding only the new entry.
    ///
    /// # Errors
    ///
    /// The key is not a restart key, the entry names another unit key,
    /// or the lock, read, write or rename fails. On failure the previous
    /// record is unchanged and the error names its path.
    pub fn record_miss(
        &self,
        key: RecordKey,
        entry: CapabilityMiss,
    ) -> Result<Vec<CapabilityMiss>, StoreError> {
        let path = self.restart_path(key)?;
        if entry.unit_key().digest() != key.digest() {
            return Err(StoreError::MismatchedKey { path });
        }
        let _guard = self.lock_key(key)?;
        let mut entries = match self.read_restart(key) {
            Ok(Some(current)) => current,
            Ok(None) | Err(StoreError::Corrupt { .. }) => Vec::new(),
            Err(error) => return Err(error),
        };
        entries.push(entry);
        sort_entries(&mut entries);
        self.publish_locked(key, &restart::encode(&entries))?;
        Ok(entries)
    }

    /// The restart lookup of D51: the entries of `key` that still match
    /// under `digest_of`. An absent or corrupt record matches nothing.
    #[must_use]
    pub fn lookup_restart(
        &self,
        key: RecordKey,
        digest_of: impl Fn(&Path) -> Option<Digest>,
    ) -> Vec<CapabilityMiss> {
        match self.read_restart(key) {
            Ok(Some(entries)) => entries
                .into_iter()
                .filter(|entry| restart::sources_match(entry.sources(), &digest_of))
                .collect(),
            _ => Vec::new(),
        }
    }

    fn publish_locked(&self, key: RecordKey, bytes: &[u8]) -> Result<(), StoreError> {
        let path = self.record_path(key);
        let dir = self.root.join(kind_dir(key.kind()));
        create_dir(&dir)?;
        let temp = temp_path(&dir, key);
        write_temp(&temp, key.kind(), bytes)?;
        rename_temp(&temp, &path)
    }

    fn lock_key(&self, key: RecordKey) -> Result<KeyGuard, StoreError> {
        let path = self.lock_path(key);
        if let Some(parent) = path.parent() {
            create_dir(parent)?;
        }
        let file = File::options()
            .create(true)
            .write(true)
            .truncate(false)
            .open(&path)
            .map_err(|error| StoreError::store_write_failed(path.clone(), "lock", &error))?;
        file.lock()
            .map_err(|error| StoreError::store_write_failed(path.clone(), "lock", &error))?;
        Ok(KeyGuard { file })
    }

    fn record_path(&self, key: RecordKey) -> PathBuf {
        self.root
            .join(kind_dir(key.kind()))
            .join(key.digest().to_hex())
    }

    fn lock_path(&self, key: RecordKey) -> PathBuf {
        let name = format!("{}-{}.lock", key.kind().name(), key.digest().to_hex());
        self.root.join("locks").join(name)
    }

    fn restart_path(&self, key: RecordKey) -> Result<PathBuf, StoreError> {
        if key.kind() != RecordKind::Restart {
            return Err(StoreError::InvalidKind {
                key: format!("{}:{}", key.kind().name(), key.digest().to_hex()),
            });
        }
        Ok(self.record_path(key))
    }
}

fn present(value: Option<&std::ffi::OsStr>) -> Option<&std::ffi::OsStr> {
    value.filter(|value| !value.is_empty())
}

/// Resolves the store directory of D51 from the three variables:
/// `CRABINARY_STORE`, else `$XDG_CACHE_HOME/crabinary/store`, else
/// `$HOME/.cache/crabinary/store`. An empty variable counts as unset.
#[must_use]
pub fn resolve_dir_from(
    store: Option<&std::ffi::OsStr>,
    xdg_cache_home: Option<&std::ffi::OsStr>,
    home: Option<&std::ffi::OsStr>,
) -> Option<PathBuf> {
    if let Some(value) = present(store) {
        return Some(PathBuf::from(value));
    }
    if let Some(value) = present(xdg_cache_home) {
        return Some(PathBuf::from(value).join("crabinary").join("store"));
    }
    present(home).map(|value| {
        PathBuf::from(value)
            .join(".cache")
            .join("crabinary")
            .join("store")
    })
}

struct KeyGuard {
    file: File,
}

impl Drop for KeyGuard {
    fn drop(&mut self) {
        let _ = self.file.unlock();
    }
}

fn create_dir(path: &Path) -> Result<(), StoreError> {
    std::fs::create_dir_all(path)
        .map_err(|error| StoreError::store_write_failed(path.to_path_buf(), "create", &error))
}

fn kind_dir(kind: RecordKind) -> PathBuf {
    PathBuf::from(kind.name())
}

fn read_verified(path: &Path, key: RecordKey) -> Result<Option<Vec<u8>>, StoreError> {
    let mut file = match File::open(path) {
        Ok(file) => file,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(StoreError::Read {
                path: path.to_path_buf(),
                operation: "open",
                errno: error.raw_os_error().unwrap_or(0),
            });
        }
    };
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|error| StoreError::Read {
            path: path.to_path_buf(),
            operation: "read",
            errno: error.raw_os_error().unwrap_or(0),
        })?;
    match verify(&bytes, path, key) {
        Ok(payload) => Ok(Some(payload)),
        Err(error) => Err(error),
    }
}

fn verify(bytes: &[u8], path: &Path, key: RecordKey) -> Result<Vec<u8>, StoreError> {
    let corrupt = || StoreError::Corrupt {
        path: path.to_path_buf(),
    };
    if bytes.len() < HEADER_LEN + 64 || &bytes[..5] != MAGIC {
        return Err(corrupt());
    }
    if RecordKind::from_tag(bytes[5]) != Some(key.kind()) {
        return Err(corrupt());
    }
    let len = usize::try_from(u64::from_le_bytes(
        bytes[6..14].try_into().map_err(|_| corrupt())?,
    ))
    .map_err(|_| corrupt())?;
    if bytes.len() != HEADER_LEN + len + 64 {
        return Err(corrupt());
    }
    let (body, trailer) = bytes.split_at(bytes.len() - 64);
    if Digest::of(body).to_hex().as_bytes() != trailer {
        return Err(corrupt());
    }
    Ok(body[HEADER_LEN..].to_vec())
}

fn temp_path(dir: &Path, key: RecordKey) -> PathBuf {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let name = format!(
        ".tmp-{}-{}-{}-{}",
        key.kind().name(),
        key.digest().to_hex(),
        std::process::id(),
        COUNTER.fetch_add(1, Ordering::Relaxed)
    );
    dir.join(name)
}

fn write_temp(path: &Path, kind: RecordKind, payload: &[u8]) -> Result<(), StoreError> {
    let mut file = File::create(path)
        .map_err(|error| StoreError::store_write_failed(path.to_path_buf(), "create", &error))?;
    let mut framed = Vec::with_capacity(HEADER_LEN + payload.len() + 64);
    framed.extend_from_slice(MAGIC);
    framed.push(kind.tag());
    framed.extend_from_slice(
        &u64::try_from(payload.len())
            .unwrap_or(u64::MAX)
            .to_le_bytes(),
    );
    framed.extend_from_slice(payload);
    let trailer = Digest::of(&framed).to_hex();
    framed.extend_from_slice(trailer.as_bytes());
    if let Err(error) = file
        .write_all(&framed)
        .map_err(|error| StoreError::store_write_failed(path.to_path_buf(), "write", &error))
    {
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    if let Err(error) = file
        .sync_all()
        .map_err(|error| StoreError::store_write_failed(path.to_path_buf(), "sync", &error))
    {
        let _ = std::fs::remove_file(path);
        return Err(error);
    }
    Ok(())
}

fn rename_temp(temp: &Path, destination: &Path) -> Result<(), StoreError> {
    match std::fs::rename(temp, destination) {
        Ok(()) => Ok(()),
        Err(error) => {
            let _ = std::fs::remove_file(temp);
            Err(StoreError::store_write_failed(
                destination.to_path_buf(),
                "rename",
                &error,
            ))
        }
    }
}

#[cfg(test)]
mod tests;
