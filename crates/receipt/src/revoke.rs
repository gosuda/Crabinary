//! The revocation ledger: authority, not cache (D20, S0 task 17).

use std::collections::BTreeSet;
use std::fs::{DirBuilder, File, OpenOptions};
use std::io::Write as _;
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};

use crate::canonical;
use crate::capability::Capability;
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

fn authority_dir() -> Option<PathBuf> {
    if let Some(state) = std::env::var_os("XDG_STATE_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(state).join("crabinary/authority"));
    }
    let home = std::env::var_os("HOME").filter(|value| !value.is_empty())?;
    Some(PathBuf::from(home).join(".local/state/crabinary/authority"))
}

fn owned_by(uid: u32, euid: u32) -> bool {
    uid == euid
}

fn effective_uid() -> Option<u32> {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix("Uid:")?
                    .split_whitespace()
                    .nth(1)?
                    .parse()
                    .ok()
            })
        })
        .or_else(|| {
            std::fs::metadata("/proc/self")
                .ok()
                .map(|metadata| metadata.uid())
        })
}

/// Creates the directory if it is absent, safely against a concurrent creator,
/// and refuses one that another user owns.
fn ensure_dir(authority: &Path) -> Result<(), RevokeError> {
    DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(authority)
        .map_err(|_| failure(authority, "create"))?;
    let uid = std::fs::metadata(authority)
        .map(|metadata| metadata.uid())
        .map_err(|_| failure(authority, "create"))?;
    let euid = effective_uid().ok_or_else(|| failure(authority, "create"))?;
    if !owned_by(uid, euid) {
        return Err(failure(authority, "create"));
    }
    Ok(())
}

fn open_lock(authority: &Path) -> Result<File, RevokeError> {
    let lock = authority.join("lock");
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(&lock)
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

fn sync_dir(authority: &Path) -> Result<(), RevokeError> {
    let dir = File::open(authority).map_err(|_| failure(authority, "sync-directory"))?;
    dir.sync_all()
        .map_err(|_| failure(authority, "sync-directory"))
}

/// Appends one revocation for the exact grant identity and syncs it (D20).
///
/// # Errors
///
/// Returns the failed authority path and operation.
pub fn revoke(capability: &Capability, binding: &Binding) -> Result<(), RevokeError> {
    let authority = authority_dir().ok_or_else(|| failure(Path::new(""), "create"))?;
    revoke_at(&authority, capability, binding)
}

fn revoke_at(
    authority: &Path,
    capability: &Capability,
    binding: &Binding,
) -> Result<(), RevokeError> {
    ensure_dir(authority)?;
    let lock = open_lock(authority)?;
    lock.lock()
        .map_err(|_| failure(&authority.join("lock"), "create"))?;
    let ledger = authority.join("revocations");
    let mut file = append_file(&ledger)?;
    let line = row_line(capability, binding)?;
    file.write_all(&line)
        .and_then(|()| file.flush())
        .map_err(|_| failure(&ledger, "append"))?;
    file.sync_all().map_err(|_| failure(&ledger, "sync-file"))?;
    drop(file);
    sync_dir(authority)
}

fn append_file(ledger: &Path) -> Result<File, RevokeError> {
    match OpenOptions::new()
        .append(true)
        .create_new(true)
        .mode(0o600)
        .open(ledger)
    {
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

fn lookup_at(authority: &Path, grants: &[Grant]) -> Lookup {
    if ensure_dir(authority).is_err() {
        return unreadable();
    }
    let Ok(lock) = open_lock(authority) else {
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
/// Fail-closed: an unresolved authority, an unreadable or unparseable ledger
/// or a failed lock gives no grant (D20).
#[must_use]
pub fn lookup(grants: &[Grant]) -> Lookup {
    let authority = authority_dir();
    lookup_with(authority.as_deref(), grants)
}

/// Looks up the effective grants under an optional authority directory.
///
/// `None` gives the unresolved digest and no grants.
#[must_use]
pub(crate) fn lookup_with(authority: Option<&Path>, grants: &[Grant]) -> Lookup {
    let Some(authority) = authority else {
        return Lookup {
            effective: Vec::new(),
            revocations_digest: Digest::of(b"unresolved"),
        };
    };
    lookup_at(authority, grants)
}

/// Reads the revocation ledger under the shared lock.
///
/// Returns an empty set when the ledger is absent, and `None` when the
/// authority is unresolved, the ledger is unreadable or unparseable, or
/// the shared lock cannot be taken (fail-closed, D20).
#[must_use]
pub fn revoked() -> Option<Revoked> {
    let authority = authority_dir();
    revoked_with(authority.as_deref())
}

/// Looks up the revoked grant identities under an optional authority directory.
///
/// `None` gives `None`.
pub(crate) fn revoked_with(authority: Option<&Path>) -> Option<Revoked> {
    let authority = authority?;
    revoked_at(authority)
}

fn revoked_at(authority: &Path) -> Option<Revoked> {
    ensure_dir(authority).ok()?;
    let lock = open_lock(authority).ok()?;
    lock.lock_shared().ok()?;
    let ledger = authority.join("revocations");
    let bytes = match std::fs::read(&ledger) {
        Ok(bytes) => bytes,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            return Some(Revoked::new());
        }
        Err(_) => return None,
    };
    parse_ledger(&bytes).ok()
}

#[cfg(test)]
mod tests;
