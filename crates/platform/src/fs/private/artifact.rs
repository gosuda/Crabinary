//! Build-artifact, temporary-root, and mount-execution pathname verification.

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

/// Verifies that regular file `path` is owned by the effective user and denies non-owner writes.
///
/// # Errors
///
/// Returns `PermissionDenied` if `path` is a symlink, foreign-owned, or shared-writable.
#[cfg(unix)]
pub fn verify_owner_only_file(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let uid = super::effective_uid().ok_or_else(identity_unavailable)?;
    verify_unix_artifact_node(path, metadata, uid)
}

/// Verifies that regular file `path` is non-symlink and owner-only writable on non-Unix hosts.
///
/// # Errors
///
/// Returns `PermissionDenied` if `path` is a symlink or permits non-owner writes.
#[cfg(not(unix))]
pub fn verify_owner_only_file(path: &Path, metadata: &Metadata) -> io::Result<()> {
    super::super::nofollow::verify_non_unix_owner_only_file(path, metadata)
}

/// Verifies that `path` and its directory chain cannot be modified or replaced by any non-owner local user.
///
/// # Errors
///
/// Returns `PermissionDenied` when `path` is a symlink, foreign-owned, or writable by group, ACL, or others.
#[cfg(unix)]
pub fn ensure_trusted_artifact(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let uid = super::effective_uid().ok_or_else(identity_unavailable)?;
    verify_unix_artifact_node(path, metadata, uid)?;
    verify_unix_symlink_ancestors(path, uid, 1)?;
    verify_unix_parent_chain(parent_or_dot(path), uid)
}

/// Verifies that `path` is not a symbolic link or reparse point before passing it to an external runner.
///
/// # Errors
///
/// Returns `PermissionDenied` when `path` is a symbolic link or reparse point.
#[cfg(not(unix))]
pub fn ensure_trusted_artifact(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if super::super::nofollow::is_link_or_reparse(&link_meta)
        || super::super::nofollow::is_link_or_reparse(metadata)
    {
        return Err(denied("artifact path is a symbolic link"));
    }
    Ok(())
}

/// Verifies that `dir` is safe to hold caller-private `0700` temporary subdirectories.
///
/// # Errors
///
/// Returns `PermissionDenied` when `dir` or an ancestor is untrusted or non-sticky shared-writable.
#[cfg(unix)]
pub fn ensure_trusted_temp_parent(dir: &Path) -> io::Result<()> {
    let uid = super::effective_uid().ok_or_else(identity_unavailable)?;
    verify_unix_symlink_ancestors(dir, uid, 0)?;
    let canonical = dir.canonicalize()?;
    if !std::fs::metadata(&canonical)?.is_dir() {
        return Err(denied("temporary parent path is not a directory"));
    }
    verify_unix_outer_ancestor(&canonical, uid)?;
    for ancestor in canonical.ancestors().skip(1) {
        verify_unix_outer_ancestor(ancestor, uid)?;
    }
    Ok(())
}

/// Verifies that `dir` is an existing non-symlink, non-reparse directory on non-Unix hosts.
///
/// # Errors
///
/// Returns `PermissionDenied` if `dir` is a symbolic link, reparse point, or non-directory.
#[cfg(not(unix))]
pub fn ensure_trusted_temp_parent(dir: &Path) -> io::Result<()> {
    let link_meta = std::fs::symlink_metadata(dir)?;
    if super::super::nofollow::is_link_or_reparse(&link_meta) || !link_meta.is_dir() {
        return Err(denied("temporary parent path is untrusted"));
    }
    Ok(())
}

/// Reports whether the filesystem backing `dir` (or its closest existing ancestor) permits executing binaries.
#[must_use]
pub fn directory_allows_execution(dir: &Path) -> bool {
    let Some(existing) = longest_existing_ancestor(dir) else {
        return false;
    };
    #[cfg(target_os = "linux")]
    return linux_path_allows_execution(existing);
    #[cfg(not(target_os = "linux"))]
    existing.is_dir()
}

fn longest_existing_ancestor(path: &Path) -> Option<&Path> {
    path.ancestors()
        .find(|candidate| !candidate.as_os_str().is_empty() && candidate.exists())
}

#[cfg(target_os = "linux")]
fn linux_path_allows_execution(existing: &Path) -> bool {
    let Ok(canonical) = existing.canonicalize() else {
        return false;
    };
    let Ok(mountinfo) = std::fs::read_to_string("/proc/self/mountinfo") else {
        return true;
    };
    mountinfo_allows_execution(&canonical, &mountinfo)
}

#[cfg(target_os = "linux")]
fn mountinfo_allows_execution(canonical: &Path, mountinfo: &str) -> bool {
    let mut best_depth = 0_usize;
    let mut best_opts: Option<&str> = None;
    for line in mountinfo.lines() {
        let mut fields = line.split_whitespace();
        let (Some(raw_mp), Some(opts)) = (fields.nth(4), fields.next()) else {
            continue;
        };
        let mp = unescape_mount_path(raw_mp);
        let mp_path = Path::new(&mp);
        let depth = mp_path.components().count();
        if canonical.starts_with(mp_path) && depth >= best_depth {
            best_depth = depth;
            best_opts = Some(opts);
        }
    }
    best_opts.is_none_or(|opts| !opts.split(',').any(|opt| matches!(opt, "noexec" | "ro")))
}

#[cfg(target_os = "linux")]
fn unescape_mount_path(raw: &str) -> String {
    raw.replace("\\040", " ")
        .replace("\\011", "\t")
        .replace("\\012", "\n")
        .replace("\\134", "\\")
}

#[cfg(unix)]
fn parent_or_dot(path: &Path) -> &Path {
    path.parent()
        .filter(|dir| !dir.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

fn denied(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

#[cfg(unix)]
fn identity_unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "effective user identity unavailable",
    )
}

#[cfg(unix)]
fn reject_group_or_world_writable(mode: u32) -> io::Result<()> {
    if mode & 0o022 != 0 {
        return Err(denied(
            "artifact or target directory allows non-owner writes",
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
            "artifact directory owner differs from effective user",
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
    let overflow = unmapped_root_overflow_uid();
    if !is_trusted_ancestor_owner(ancestor, link_meta.uid(), mode, uid, overflow) {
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
