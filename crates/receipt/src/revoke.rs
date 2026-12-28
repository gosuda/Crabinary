//! The revocation ledger: authority, not cache (D20, S0 task 17).

use std::collections::BTreeSet;
use std::fs::{File, OpenOptions};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};

use crate::canonical;
use crate::capability::{Capability, Uses};
use crate::digest::Digest;
use crate::grant::{Binding, Grant, Row};

/// A failed authority operation of `revoke` (D20).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct RevokeError {
    /// The failed authority path.
    pub path: PathBuf,
    /// One of `create`, `append`, `sync-file`, `sync-directory`.
    pub operation: &'static str,
}

impl std::fmt::Display for RevokeError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "authority {} failed at {}",
            self.operation,
            self.path.display()
        )
    }
}

impl std::error::Error for RevokeError {}

fn failure(path: &Path, operation: &'static str) -> RevokeError {
    RevokeError {
        path: path.to_path_buf(),
        operation,
    }
}

/// The effective grants and the digest of the ledger bytes read (D51).
#[derive(Clone, Debug)]
pub struct Lookup {
    /// The grants that no revocation names, in input order.
    pub effective: Vec<Grant>,
    /// SHA-256 of the ledger bytes, of `unresolved`, or of `unreadable`.
    pub revocations_digest: Digest,
}

/// Revoked grant identities: capability and canonical binding bytes.
/// The second element is canonical binding bytes (D51 order, Binding has no Ord).
pub type Revoked = BTreeSet<(Capability, Vec<u8>)>;

/// The host filesystem operations that the revocation authority requires.
///
/// `receipt` owns the ledger format, lock ordering and fail-closed policy. The
/// host implementation owns user-private directory and file creation plus
/// directory synchronization.
pub trait AuthorityHost {
    /// Creates `path` as an owned private directory or verifies an existing one.
    ///
    /// # Errors
    ///
    /// The directory cannot be created or its ownership cannot be established.
    fn ensure_owned_private_directory(&self, path: &Path) -> io::Result<()>;

    /// Opens `path` for update, creating it as a private file when absent.
    ///
    /// # Errors
    ///
    /// The file cannot be opened or created.
    fn open_private_update_file(&self, path: &Path) -> io::Result<File>;

    /// Creates `path` as a new private append-only file.
    ///
    /// # Errors
    ///
    /// The file exists or cannot be created.
    fn create_private_append_file(&self, path: &Path) -> io::Result<File>;

    /// Syncs the directory `path` to durable storage.
    ///
    /// # Errors
    ///
    /// The directory cannot be opened or synced.
    fn sync_directory(&self, path: &Path) -> io::Result<()>;
}

fn ensure_dir(host: &dyn AuthorityHost, authority: &Path) -> Result<(), RevokeError> {
    host.ensure_owned_private_directory(authority)
        .map_err(|_| failure(authority, "create"))
}

fn open_lock(host: &dyn AuthorityHost, authority: &Path) -> Result<File, RevokeError> {
    let lock = authority.join("lock");
    host.open_private_update_file(&lock)
        .map_err(|_| failure(&lock, "create"))
}

fn row_line(capability: &Capability, binding: &Binding) -> Result<Vec<u8>, RevokeError> {
    let row = Row {
        binding: binding.clone(),
        capability: capability.clone(),
    };
    canonical::to_line(&row).map_err(|_| RevokeError {
        path: PathBuf::new(),
        operation: "create",
    })
}

fn sync_dir(host: &dyn AuthorityHost, authority: &Path) -> Result<(), RevokeError> {
    host.sync_directory(authority)
        .map_err(|_| failure(authority, "sync-directory"))
}

/// Appends one revocation for the exact grant identity under `authority` and syncs it (D20).
/// `None` is an unresolved authority.
///
/// # Errors
///
/// Returns the failed authority path and operation. An unresolved authority is
/// a `create` failure with an empty path.
pub fn revoke_in(
    authority: Option<&Path>,
    capability: &Capability,
    binding: &Binding,
    host: &dyn AuthorityHost,
) -> Result<(), RevokeError> {
    let authority = authority.ok_or_else(|| failure(Path::new(""), "create"))?;
    revoke_at(authority, capability, binding, host)
}

fn revoke_at(
    authority: &Path,
    capability: &Capability,
    binding: &Binding,
    host: &dyn AuthorityHost,
) -> Result<(), RevokeError> {
    ensure_dir(host, authority)?;
    let lock = open_lock(host, authority)?;
    lock.lock()
        .map_err(|_| failure(&authority.join("lock"), "create"))?;
    let ledger = authority.join("revocations");
    let mut file = append_file(host, &ledger)?;
    let line = row_line(capability, binding)?;
    file.write_all(&line)
        .and_then(|()| file.flush())
        .map_err(|_| failure(&ledger, "append"))?;
    file.sync_all().map_err(|_| failure(&ledger, "sync-file"))?;
    drop(file);
    sync_dir(host, authority)
}

fn append_file(host: &dyn AuthorityHost, ledger: &Path) -> Result<File, RevokeError> {
    match host.create_private_append_file(ledger) {
        Ok(file) => Ok(file),
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => OpenOptions::new()
            .append(true)
            .open(ledger)
            .map_err(|_| failure(ledger, "append")),
        Err(_) => Err(failure(ledger, "create")),
    }
}

fn parse_ledger(bytes: &[u8]) -> Result<Revoked, ()> {
    let mut revoked = Revoked::new();
    if bytes.is_empty() {
        return Ok(revoked);
    }
    if bytes.last() != Some(&b'\n') {
        return Err(());
    }
    let segments: Vec<&[u8]> = bytes.split(|byte| *byte == b'\n').collect();
    if segments
        .iter()
        .enumerate()
        .any(|(index, segment)| segment.is_empty() && index + 1 != segments.len())
    {
        return Err(());
    }
    for segment in segments {
        if segment.is_empty() {
            continue;
        }
        let row: Row = canonical::from_slice(segment).map_err(|_| ())?;
        revoked.insert((
            row.capability,
            canonical::to_vec(&row.binding).unwrap_or_default(),
        ));
    }
    Ok(revoked)
}

fn unreadable() -> Lookup {
    Lookup {
        effective: Vec::new(),
        revocations_digest: Digest::of(b"unreadable"),
    }
}

/// The grants that no revoked identity names, in input order.
#[must_use]
pub fn effective_grants<'a>(grants: &'a [Grant], revoked: &Revoked) -> Vec<&'a Grant> {
    grants
        .iter()
        .filter(|grant| {
            !revoked.contains(&(
                grant.capability().clone(),
                canonical::to_vec(grant.binding()).unwrap_or_default(),
            ))
        })
        .collect()
}

fn lookup_at(authority: &Path, grants: &[Grant], host: &dyn AuthorityHost) -> Lookup {
    if ensure_dir(host, authority).is_err() {
        return unreadable();
    }
    let Ok(lock) = open_lock(host, authority) else {
        return unreadable();
    };
    if lock.lock_shared().is_err() {
        return unreadable();
    }
    read_ledger(authority, grants)
}

fn read_ledger(authority: &Path, grants: &[Grant]) -> Lookup {
    let ledger = authority.join("revocations");
    let bytes = match std::fs::read(&ledger) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Lookup {
                effective: grants.to_vec(),
                revocations_digest: Digest::of(b""),
            };
        }
        Err(_) => return unreadable(),
    };
    let digest = Digest::of(&bytes);
    match parse_ledger(&bytes) {
        Ok(revoked) => Lookup {
            effective: effective_grants(grants, &revoked)
                .into_iter()
                .cloned()
                .collect(),
            revocations_digest: digest,
        },
        Err(()) => unreadable(),
    }
}

/// Reads the ledger under the shared lock and returns the effective grants.
///
/// `None` gives the unresolved digest and no grants. Fail-closed: an
/// unreadable or unparseable ledger or a failed lock gives no grant (D20).
#[must_use]
pub fn lookup_in(authority: Option<&Path>, grants: &[Grant], host: &dyn AuthorityHost) -> Lookup {
    let Some(authority) = authority else {
        return Lookup {
            effective: Vec::new(),
            revocations_digest: Digest::of(b"unresolved"),
        };
    };
    lookup_at(authority, grants, host)
}

/// Checks whether any grant identity in `used` is revoked or invalidated under the shared lock (D20, D51).
///
/// An empty `used` set requires no grant authority and returns `false`. When `used` is nonempty,
/// an unresolved authority, failed shared lock, or unreadable ledger fails closed and returns `true`.
#[must_use]
pub fn any_used_revoked(authority: Option<&Path>, used: &Uses, host: &dyn AuthorityHost) -> bool {
    if used.as_slice().is_empty() {
        return false;
    }
    let Some(authority) = authority else {
        return true;
    };
    let Some(revoked) = revoked_in(authority, host) else {
        return true;
    };
    used.as_slice().iter().any(|(capability, binding)| {
        let Ok(bytes) = canonical::to_vec(binding) else {
            return true;
        };
        revoked.contains(&(capability.clone(), bytes))
    })
}

/// Reads the revoked identities under the shared lock, or returns `None` on failure.
#[must_use]
pub fn revoked_in(authority: &Path, host: &dyn AuthorityHost) -> Option<Revoked> {
    ensure_dir(host, authority).ok()?;
    let lock = open_lock(host, authority).ok()?;
    lock.lock_shared().ok()?;
    let ledger = authority.join("revocations");
    match std::fs::read(&ledger) {
        Ok(bytes) => parse_ledger(&bytes).ok(),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Some(Revoked::new()),
        Err(_) => None,
    }
}

#[cfg(test)]
mod tests;
