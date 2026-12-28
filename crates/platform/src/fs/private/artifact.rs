//! Build-artifact, neighbor-file, and temporary-root pathname verification.

#[cfg(test)]
#[cfg(unix)]
mod tests;

use std::fs::Metadata;
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

/// Reports whether `metadata` is owned by the current effective user.
#[cfg(unix)]
#[must_use]
pub fn is_owned_by_effective_user(metadata: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    super::effective_uid().is_some_and(|uid| metadata.uid() == uid)
}

/// Reports whether `metadata` is accessible to the current effective user on non-Unix hosts.
#[cfg(not(unix))]
#[must_use]
pub fn is_owned_by_effective_user(metadata: &Metadata) -> bool {
    let _ = metadata;
    true
}

/// Reports whether `metadata` is owned by the effective user and has neither group nor world write bits.
#[cfg(unix)]
#[must_use]
pub fn is_owner_only_writable(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    is_owned_by_effective_user(metadata) && metadata.permissions().mode() & 0o022 == 0
}

/// Reports whether `metadata` cannot be modified concurrently while opened through [`crate::fs::open_library`].
#[cfg(not(unix))]
#[must_use]
pub fn is_owner_only_writable(metadata: &Metadata) -> bool {
    let _ = metadata;
    true
}

/// Verifies that an unindexed neighboring runtime file `path` matches `metadata`, is a regular
/// non-symlink file owned by the effective user, and allows neither group/world writes nor extended ACLs.
///
/// # Errors
///
/// Returns `PermissionDenied` when `path` is a symbolic link, non-regular file, swapped inode,
/// owned by another user, writable by group or others, or carries an extended ACL.
#[cfg(unix)]
pub fn verify_private_neighbor_file(path: &Path, metadata: &Metadata) -> io::Result<()> {
    if !metadata.is_file() {
        return Err(denied("neighbor path is not a regular file"));
    }
    let uid = super::effective_uid().ok_or_else(identity_unavailable)?;
    verify_unix_artifact_node(path, metadata, uid)
}

/// Verifies that an unindexed neighboring runtime file `path` is a non-symlink regular file on non-Unix hosts.
///
/// # Errors
///
/// Returns `PermissionDenied` when `path` is a symbolic link or non-regular file.
#[cfg(not(unix))]
pub fn verify_private_neighbor_file(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() || !link_meta.is_file() || !metadata.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "neighbor path is a symbolic link or non-regular file",
        ));
    }
    Ok(())
}

/// Verifies that `path` and its directory chain cannot be modified or replaced by any non-owner
/// local user (including shared group members, unmapped userns peers, ACL grantees, or world-writable paths).
///
/// # Errors
///
/// Returns `PermissionDenied` when `path` is a symbolic link, its owner differs from the
/// effective user, or `path` or an enclosing non-sticky directory allows group, ACL, or world writes.
#[cfg(unix)]
pub fn ensure_trusted_artifact(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let uid = super::effective_uid().ok_or_else(identity_unavailable)?;
    verify_unix_artifact_node(path, metadata, uid)?;
    verify_unix_symlink_ancestors(path, uid, 1)?;
    verify_unix_parent_chain(parent_or_dot(path), uid)
}

/// Verifies that `path` is not a symbolic link before passing it to an external runner on Windows.
///
/// # Errors
///
/// Returns `PermissionDenied` when `path` is a symbolic link.
#[cfg(not(unix))]
pub fn ensure_trusted_artifact(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let _ = metadata;
    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "artifact path is a symbolic link",
        ));
    }
    Ok(())
}

/// Verifies that `dir` is safe to hold caller-private `0700` temporary subdirectories without
/// allowing unprivileged local peers to rename or substitute entries inside `dir`.
///
/// # Errors
///
/// Returns `PermissionDenied` when `dir` or an ancestor is owned by an untrusted user, traverses
/// an untrusted symlink, or is writable by group/others without the sticky bit (`0o1000`).
#[cfg(unix)]
pub fn ensure_trusted_temp_parent(dir: &Path) -> io::Result<()> {
    let uid = super::effective_uid().ok_or_else(identity_unavailable)?;
    verify_unix_symlink_ancestors(dir, uid, 0)?;
    let canonical = dir.canonicalize()?;
    let meta = std::fs::metadata(&canonical)?;
    if !meta.is_dir() {
        return Err(denied("temporary parent path is not a directory"));
    }
    verify_unix_outer_ancestor(&canonical, uid)?;
    for ancestor in canonical.ancestors().skip(1) {
        verify_unix_outer_ancestor(ancestor, uid)?;
    }
    Ok(())
}

/// Verifies that `dir` is an existing non-symlink directory on non-Unix hosts.
///
/// # Errors
///
/// Returns `PermissionDenied` if `dir` is a symbolic link or not a directory.
#[cfg(not(unix))]
pub fn ensure_trusted_temp_parent(dir: &Path) -> io::Result<()> {
    let link_meta = std::fs::symlink_metadata(dir)?;
    if link_meta.file_type().is_symlink() || !link_meta.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "temporary parent path is untrusted",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn parent_or_dot(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

#[cfg(unix)]
fn denied(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

#[cfg(unix)]
fn identity_unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "effective user identity is unavailable",
    )
}

#[cfg(unix)]
fn reject_group_or_world_writable(mode: u32) -> io::Result<()> {
    if mode & 0o022 != 0 {
        return Err(denied(
            "artifact or target directory is writable by group or others",
        ));
    }
    Ok(())
}

#[cfg(unix)]
fn verify_unix_artifact_node(path: &Path, metadata: &Metadata, uid: u32) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() {
        return Err(denied("artifact path is a symbolic link"));
    }
    if (link_meta.dev(), link_meta.ino()) != (metadata.dev(), metadata.ino()) {
        return Err(denied("artifact path changed during verification"));
    }
    if metadata.uid() != uid {
        return Err(denied("artifact owner differs from the effective user"));
    }
    reject_group_or_world_writable(metadata.permissions().mode())?;
    reject_extended_acl(path)
}

#[cfg(unix)]
fn verify_unix_symlink_ancestors(path: &Path, uid: u32, skip_count: usize) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    let absolute = absolutize_for_walk(path)?;
    for ancestor in absolute.ancestors().skip(skip_count) {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        if let Ok(meta) = std::fs::symlink_metadata(ancestor)
            && meta.file_type().is_symlink()
            && meta.uid() != uid
            && meta.uid() != 0
        {
            return Err(denied("ancestor symbolic link owner is untrusted"));
        }
    }
    Ok(())
}

#[cfg(unix)]
fn absolutize_for_walk(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    Ok(crate::process::working_directory()?.join(path))
}

#[cfg(unix)]
fn verify_unix_parent_chain(parent: &Path, uid: u32) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let canonical = parent.canonicalize()?;
    let immediate = std::fs::metadata(&canonical)?;
    if immediate.uid() != uid {
        return Err(denied(
            "artifact directory owner differs from the effective user",
        ));
    }
    reject_group_or_world_writable(immediate.permissions().mode())?;
    reject_extended_acl(&canonical)?;
    for ancestor in canonical.ancestors().skip(1) {
        verify_unix_outer_ancestor(ancestor, uid)?;
    }
    Ok(())
}

#[cfg(unix)]
fn verify_unix_outer_ancestor(ancestor: &Path, uid: u32) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let link_meta = std::fs::symlink_metadata(ancestor)?;
    if link_meta.file_type().is_symlink() {
        return Err(denied("canonical ancestor resolved to a symbolic link"));
    }
    let mode = link_meta.permissions().mode();
    if !is_trusted_ancestor_owner(
        ancestor,
        link_meta.uid(),
        mode,
        uid,
        unmapped_root_overflow_uid(),
    ) {
        return Err(denied("ancestor directory owner is untrusted"));
    }
    if mode & 0o1000 == 0 {
        reject_group_or_world_writable(mode)?;
        reject_extended_acl(ancestor)?;
    }
    Ok(())
}

#[cfg(unix)]
fn is_trusted_ancestor_owner(
    ancestor: &Path,
    owner: u32,
    mode: u32,
    uid: u32,
    overflow_uid: Option<u32>,
) -> bool {
    if owner == uid || owner == 0 {
        return true;
    }
    overflow_uid == Some(owner) && is_fhs_system_base_ancestor(ancestor, mode)
}

#[cfg(unix)]
fn is_fhs_system_base_ancestor(ancestor: &Path, mode: u32) -> bool {
    match ancestor.to_str() {
        Some("/" | "/home" | "/var" | "/run" | "/run/user") => mode & 0o022 == 0,
        Some("/tmp" | "/var/tmp") => (mode & 0o1000 != 0) || (mode & 0o022 == 0),
        _ => false,
    }
}

#[cfg(target_os = "linux")]
fn unmapped_root_overflow_uid() -> Option<u32> {
    static OVERFLOW: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *OVERFLOW.get_or_init(detect_unmapped_root_overflow_uid)
}

#[cfg(target_os = "linux")]
fn detect_unmapped_root_overflow_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt as _;

    let map = std::fs::read_to_string("/proc/self/uid_map").ok()?;
    if uid_zero_is_mapped(&map) {
        return None;
    }
    let overflow = std::fs::read_to_string("/proc/sys/kernel/overflowuid")
        .ok()
        .and_then(|raw| raw.trim().parse::<u32>().ok())
        .unwrap_or(65_534);
    let root_uid = std::fs::metadata("/").ok()?.uid();
    (root_uid == overflow).then_some(overflow)
}

#[cfg(target_os = "linux")]
fn uid_zero_is_mapped(uid_map: &str) -> bool {
    for line in uid_map.lines() {
        let mut cols = line.split_whitespace();
        let inside = cols.next().and_then(|val| val.parse::<u64>().ok());
        let _outside = cols.next();
        let count = cols.next().and_then(|val| val.parse::<u64>().ok());
        if let (Some(0), Some(len)) = (inside, count)
            && len > 0
        {
            return true;
        }
    }
    false
}

#[cfg(all(unix, not(target_os = "linux")))]
fn unmapped_root_overflow_uid() -> Option<u32> {
    None
}

#[cfg(unix)]
fn reject_extended_acl(path: &Path) -> io::Result<()> {
    if has_extended_acl(path) {
        return Err(denied("artifact or target directory has an extended ACL"));
    }
    Ok(())
}

#[cfg(target_os = "macos")]
fn has_extended_acl(path: &Path) -> bool {
    let Ok(out) = std::process::Command::new("/bin/ls")
        .arg("-ld")
        .arg("--")
        .arg(path)
        .output()
    else {
        return true;
    };
    if !out.status.success() {
        return true;
    }
    let first = out
        .stdout
        .split(u8::is_ascii_whitespace)
        .next()
        .unwrap_or(b"");
    first.get(10) == Some(&b'+')
}

#[cfg(all(unix, not(target_os = "macos")))]
fn has_extended_acl(path: &Path) -> bool {
    let _ = path;
    false
}
