//! Build-artifact and target-directory ownership and permission verification.

use std::fs::Metadata;
use std::io;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::path::PathBuf;

/// Verifies that `path` and its directory chain cannot be replaced by untrusted local users.
///
/// # Errors
///
/// Returns `PermissionDenied` when `path` is a symbolic link, its owner differs from the
/// effective user, or `path` or an enclosing directory is writable by untrusted users.
#[cfg(target_os = "linux")]
pub fn ensure_trusted_artifact(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let uid = super::effective_uid().ok_or_else(identity_unavailable)?;
    let gid = super::effective_gid();
    verify_linux_artifact_node(path, metadata, uid, gid)?;
    verify_linux_symlink_ancestors(path, uid)?;
    verify_linux_parent_chain(parent_or_dot(path), uid, gid)
}

/// Verifies that `path` is not a symbolic link and neither `path` nor its enclosing directories
/// are writable by arbitrary host users.
///
/// # Errors
///
/// Returns `PermissionDenied` when `path` is a symbolic link or world-writable permissions allow
/// untrusted replacement.
#[cfg(all(unix, not(target_os = "linux")))]
pub fn ensure_trusted_artifact(path: &Path, metadata: &Metadata) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() {
        return Err(denied("artifact path is a symbolic link"));
    }
    reject_world_writable(metadata.permissions().mode())?;
    verify_unix_parent_chain(parent_or_dot(path))
}

/// Verifies that an opened build artifact passes host permission checks.
///
/// # Errors
///
/// Always succeeds on non-Unix hosts where [`crate::fs::open_library`] locks write sharing.
#[cfg(not(unix))]
pub fn ensure_trusted_artifact(path: &Path, metadata: &Metadata) -> io::Result<()> {
    let _ = (path, metadata);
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
fn reject_world_writable(mode: u32) -> io::Result<()> {
    if mode & 0o002 != 0 {
        return Err(denied("artifact or target directory is world-writable"));
    }
    Ok(())
}

#[cfg(unix)]
fn reject_unsticky_world_writable(mode: u32) -> io::Result<()> {
    if mode & 0o002 != 0 && mode & 0o1000 == 0 {
        return Err(denied(
            "ancestor directory is world-writable without sticky bit",
        ));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn identity_unavailable() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "effective user identity is unavailable",
    )
}

#[cfg(target_os = "linux")]
fn verify_linux_artifact_node(
    path: &Path,
    metadata: &Metadata,
    uid: u32,
    gid: Option<u32>,
) -> io::Result<()> {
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
    let mode = metadata.permissions().mode();
    reject_world_writable(mode)?;
    reject_foreign_group_writable(mode, metadata.gid(), gid)
}

#[cfg(target_os = "linux")]
fn verify_linux_symlink_ancestors(path: &Path, uid: u32) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    let absolute = absolutize_for_walk(path)?;
    for ancestor in absolute.ancestors().skip(1) {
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

#[cfg(target_os = "linux")]
fn absolutize_for_walk(path: &Path) -> io::Result<PathBuf> {
    if path.is_absolute() {
        return Ok(path.to_path_buf());
    }
    Ok(crate::process::working_directory()?.join(path))
}

#[cfg(target_os = "linux")]
fn verify_linux_parent_chain(parent: &Path, uid: u32, gid: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let canonical = parent.canonicalize()?;
    let immediate = std::fs::metadata(&canonical)?;
    if immediate.uid() != uid {
        return Err(denied(
            "artifact directory owner differs from the effective user",
        ));
    }
    let mode = immediate.permissions().mode();
    reject_world_writable(mode)?;
    reject_foreign_group_writable(mode, immediate.gid(), gid)?;
    for ancestor in canonical.ancestors().skip(1) {
        verify_linux_outer_ancestor(ancestor, uid, gid)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn verify_linux_outer_ancestor(ancestor: &Path, uid: u32, gid: Option<u32>) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    let meta = std::fs::metadata(ancestor)?;
    let owner = meta.uid();
    if owner != uid && owner != 0 {
        return Err(denied("ancestor directory owner is untrusted"));
    }
    let mode = meta.permissions().mode();
    reject_unsticky_world_writable(mode)?;
    if mode & 0o1000 == 0 && owner != 0 {
        reject_foreign_group_writable(mode, meta.gid(), gid)?;
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn reject_foreign_group_writable(
    mode: u32,
    file_gid: u32,
    effective_gid: Option<u32>,
) -> io::Result<()> {
    if mode & 0o020 != 0 && effective_gid.is_some_and(|egid| file_gid != egid) {
        return Err(denied("directory or artifact is writable by another group"));
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn verify_unix_parent_chain(parent: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let canonical = parent.canonicalize()?;
    let immediate = std::fs::metadata(&canonical)?;
    reject_world_writable(immediate.permissions().mode())?;
    for ancestor in canonical.ancestors().skip(1) {
        let meta = std::fs::metadata(ancestor)?;
        reject_unsticky_world_writable(meta.permissions().mode())?;
    }
    Ok(())
}

#[cfg(test)]
#[cfg(target_os = "linux")]
mod tests {
    use std::fs;
    use std::os::unix::fs::PermissionsExt as _;

    use super::ensure_trusted_artifact;

    fn check_world_writable_artifact_directory_is_rejected() {
        let base = std::env::temp_dir().join(format!(
            "platform-trusted-artifact-{}",
            crate::process::current_process_id()
        ));
        let _ = fs::remove_dir_all(&base);
        let out_dir = base.join("target/debug");
        fs::create_dir_all(&out_dir).unwrap();
        let bin = out_dir.join("app");
        fs::write(&bin, b"elf").unwrap();
        let meta = fs::metadata(&bin).unwrap();
        ensure_trusted_artifact(&bin, &meta).unwrap();

        fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o777)).unwrap();
        let err = ensure_trusted_artifact(&bin, &meta).unwrap_err();
        let _ = fs::set_permissions(&out_dir, fs::Permissions::from_mode(0o755));
        let _ = fs::remove_dir_all(&base);
        assert_eq!(err.kind(), std::io::ErrorKind::PermissionDenied);
    }

    #[test]
    fn world_writable_artifact_directory_is_rejected() {
        check_world_writable_artifact_directory_is_rejected();
    }
}
