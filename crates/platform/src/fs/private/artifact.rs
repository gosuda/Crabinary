//! Build-artifact and target-directory owner-exclusive pathname verification.

use std::fs::Metadata;
use std::io;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

/// Reports whether `metadata` is owned by the effective user and has neither group nor world write bits.
#[cfg(unix)]
#[must_use]
pub fn is_owner_only_writable(metadata: &Metadata) -> bool {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    super::effective_uid().is_some_and(|uid| metadata.uid() == uid)
        && metadata.permissions().mode() & 0o022 == 0
}

/// Reports whether `metadata` cannot be modified concurrently while opened through [`crate::fs::open_library`].
#[cfg(not(unix))]
#[must_use]
pub fn is_owner_only_writable(metadata: &Metadata) -> bool {
    let _ = metadata;
    true
}

/// Verifies that `path` and its directory chain cannot be modified or replaced by any non-owner
/// local user (including shared group members, POSIX/Darwin ACL grantees, or world-writable paths).
///
/// # Errors
///
/// Returns `PermissionDenied` when `path` is a symbolic link, its owner differs from the
/// effective user, or `path` or an enclosing non-sticky directory allows group, ACL, or world writes.
#[cfg(unix)]
pub fn ensure_trusted_artifact(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let uid = super::effective_uid().ok_or_else(identity_unavailable)?;
    verify_unix_artifact_node(path, metadata, uid)?;
    verify_unix_symlink_ancestors(path, uid)?;
    verify_unix_parent_chain(parent_or_dot(path), uid)
}

/// Verifies that `path` is not a symbolic link before passing it to an external runner on Windows
/// (where [`crate::fs::open_library`] holds `FILE_SHARE_READ` to block concurrent writes and renames).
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
fn verify_unix_symlink_ancestors(path: &Path, uid: u32) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    let absolute = absolutize_for_walk(path)?;
    for ancestor in absolute.ancestors().skip(1) {
        if ancestor.as_os_str().is_empty() {
            break;
        }
        if let Ok(meta) = std::fs::symlink_metadata(ancestor)
            && meta.file_type().is_symlink()
            && !is_trusted_owner(meta.uid(), uid)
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

    let meta = std::fs::metadata(ancestor)?;
    if !is_trusted_owner(meta.uid(), uid) {
        return Err(denied("ancestor directory owner is untrusted"));
    }
    let mode = meta.permissions().mode();
    if mode & 0o1000 == 0 {
        reject_group_or_world_writable(mode)?;
        reject_extended_acl(ancestor)?;
    }
    Ok(())
}

#[cfg(unix)]
fn is_trusted_owner(owner: u32, uid: u32) -> bool {
    owner == uid || owner == 0 || is_unmapped_root_overflow_uid(owner)
}

#[cfg(target_os = "linux")]
fn is_unmapped_root_overflow_uid(owner: u32) -> bool {
    static OVERFLOW: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    OVERFLOW.get_or_init(detect_unmapped_root_overflow_uid) == &Some(owner)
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
fn is_unmapped_root_overflow_uid(owner: u32) -> bool {
    let _ = owner;
    false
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

#[cfg(test)]
#[cfg(unix)]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    use super::ensure_trusted_artifact;

    fn check_group_and_world_writable_artifact_directories_are_rejected() {
        let base = std::env::temp_dir().join(format!(
            "platform-trusted-artifact-{}",
            crate::process::current_process_id()
        ));
        let _ = fs::remove_dir_all(&base);
        let out_dir = base.join("target/debug");
        fs::create_dir_all(&out_dir).unwrap();
        fs::set_permissions(&base, fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(base.join("target"), fs::Permissions::from_mode(0o755)).unwrap();
        fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o755)).unwrap();
        let bin = out_dir.join("app");
        fs::write(&bin, b"elf").unwrap();
        fs::set_permissions(&bin, fs::Permissions::from_mode(0o755)).unwrap();
        let meta = fs::metadata(&bin).unwrap();
        ensure_trusted_artifact(&bin, &meta).unwrap();

        fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o775)).unwrap();
        let group_err = ensure_trusted_artifact(&bin, &meta).unwrap_err();
        fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o777)).unwrap();
        let world_err = ensure_trusted_artifact(&bin, &meta).unwrap_err();
        let _ = fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&base);
        assert_eq!(group_err.kind(), std::io::ErrorKind::PermissionDenied);
        assert_eq!(world_err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn world_writable_artifact_directory_is_rejected() {
        check_group_and_world_writable_artifact_directories_are_rejected();
    }
}
