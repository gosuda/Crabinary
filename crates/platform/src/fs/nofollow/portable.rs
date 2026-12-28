//! Host-specific no-follow directory primitives for [`ContainedDirectory`].

mod anchor;
mod file_ops;
mod windows_acl;

use std::ffi::OsStr;
#[cfg(unix)]
use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

#[cfg(not(any(unix, windows)))]
use self::anchor::open_dir_nofollow_fallback;
#[cfg(windows)]
use self::anchor::open_dir_nofollow_windows;
#[cfg(unix)]
use self::anchor::{build_unix_contained_dir, nofollow_flag, open_dir_nofollow_unix};
pub(super) use self::anchor::{is_link_or_reparse, verify_anchor_impl};
pub(super) use self::file_ops::{
    open_file_options_nofollow, tighten_open_file_0600, verify_regular_file_impl,
};
#[cfg(windows)]
pub(in crate::fs) use self::windows_acl::current_windows_user_tag;
#[cfg(unix)]
use super::permission_denied;
use super::{ContainedDirectory, invalid_input};

/// Required directory permission invariant when creating or opening a [`ContainedDirectory`].
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum DirModePolicy {
    /// Any directory mode (used for caller-supplied roots and general child sweeps).
    Any,
    /// Owned by the effective user with no group or world write bits (`mode & 0o022 == 0`).
    OwnerOnlyWritable,
    /// Strictly private to the effective user (`0700` on Unix, protected owner-only DACL on Windows).
    Private0700,
}

pub(super) fn ensure_non_symlink_root(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if is_link_or_reparse(&meta) => Err(invalid_input("root path is a symlink")),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => std::fs::create_dir_all(path),
        Err(err) => Err(err),
    }
}

pub(super) fn create_dir_with_policy(
    path: &Path,
    allow_existing: bool,
    policy: DirModePolicy,
) -> io::Result<()> {
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt as _;
        let initial_mode = match policy {
            DirModePolicy::Private0700 => 0o700,
            DirModePolicy::Any | DirModePolicy::OwnerOnlyWritable => 0o755,
        };
        std::fs::DirBuilder::new().mode(initial_mode).create(path)
    };
    #[cfg(not(unix))]
    let created = std::fs::create_dir(path);
    match created {
        Ok(()) => tighten_created_dir_path(path, policy),
        Err(err) if allow_existing && err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(unix)]
fn tighten_created_dir_path(path: &Path, policy: DirModePolicy) -> io::Result<()> {
    let dir_file = open_dir_nofollow_unix(path)?;
    tighten_unix_dir_handle(&dir_file, policy)
}

#[cfg(windows)]
fn tighten_created_dir_path(path: &Path, policy: DirModePolicy) -> io::Result<()> {
    let _ = open_dir_nofollow_windows(path)?;
    tighten_windows_dir_path(path, policy)
}

#[cfg(not(any(unix, windows)))]
fn tighten_created_dir_path(path: &Path, policy: DirModePolicy) -> io::Result<()> {
    let _ = policy;
    std::fs::metadata(path).map(|_| ())
}

#[cfg(windows)]
pub(in crate::fs) fn tighten_windows_private_dir(path: &Path) -> io::Result<()> {
    let _ = open_dir_nofollow_windows(path)?;
    windows_acl::apply_private_windows_dacl(path)
}

#[cfg(windows)]
fn tighten_windows_dir_path(path: &Path, policy: DirModePolicy) -> io::Result<()> {
    match policy {
        DirModePolicy::Any => Ok(()),
        DirModePolicy::OwnerOnlyWritable => {
            windows_acl::tighten_owner_only_writable_windows_dacl(path)
        }
        DirModePolicy::Private0700 => windows_acl::apply_private_windows_dacl(path),
    }
}

#[cfg(windows)]
fn verify_windows_dir_policy(path: &Path, policy: DirModePolicy) -> io::Result<()> {
    match policy {
        DirModePolicy::Any => Ok(()),
        DirModePolicy::OwnerOnlyWritable => {
            windows_acl::verify_windows_owner_only_writable_dacl(path)
        }
        DirModePolicy::Private0700 => windows_acl::verify_windows_private_dacl(path),
    }
}

#[cfg(unix)]
fn tighten_unix_dir_handle(file: &File, policy: DirModePolicy) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    match policy {
        DirModePolicy::Any => Ok(()),
        DirModePolicy::Private0700 => fchmod_unix(file, 0o700),
        DirModePolicy::OwnerOnlyWritable => {
            let mode = file.metadata()?.permissions().mode() & 0o7777;
            if mode & 0o022 != 0 {
                fchmod_unix(file, mode & !0o022)?;
            }
            Ok(())
        }
    }
}

#[cfg(unix)]
fn fchmod_unix(file: &File, mode: u32) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    file.set_permissions(std::fs::Permissions::from_mode(mode))
}

#[cfg(unix)]
fn open_verified_dir_link_meta(path: &Path) -> io::Result<Metadata> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() || !link_meta.is_dir() {
        return Err(invalid_input(
            "directory path is a symlink or non-directory",
        ));
    }
    Ok(link_meta)
}

#[cfg(unix)]
fn verify_unix_existing_dir_meta(
    meta: &Metadata,
    link_meta: &Metadata,
    uid: u32,
    policy: DirModePolicy,
) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    if (meta.dev(), meta.ino()) != (link_meta.dev(), link_meta.ino()) {
        return Err(permission_denied("directory inode changed during open"));
    }
    match policy {
        DirModePolicy::Any => Ok(()),
        DirModePolicy::OwnerOnlyWritable => {
            if meta.uid() != uid || meta.permissions().mode() & 0o022 != 0 {
                return Err(permission_denied(
                    "directory is not owner-only writable by effective user",
                ));
            }
            Ok(())
        }
        DirModePolicy::Private0700 => {
            if meta.uid() != uid || meta.permissions().mode() & 0o077 != 0 {
                return Err(permission_denied(
                    "directory is not private to effective user",
                ));
            }
            Ok(())
        }
    }
}

#[cfg(unix)]
fn stat_and_maybe_tighten_unix(
    file: &File,
    uid: u32,
    policy: DirModePolicy,
    tighten_existing: bool,
) -> io::Result<Metadata> {
    use std::os::unix::fs::MetadataExt as _;

    let meta = file.metadata()?;
    if tighten_existing && meta.uid() == uid {
        tighten_unix_dir_handle(file, policy)?;
        return file.metadata();
    }
    Ok(meta)
}

#[cfg(unix)]
pub(super) fn open_existing_dir_impl(
    path: &Path,
    policy: DirModePolicy,
    tighten_existing: bool,
) -> io::Result<ContainedDirectory> {
    let link_meta = open_verified_dir_link_meta(path)?;
    let file = open_dir_nofollow_unix(path)?;
    let uid = current_effective_uid()?;
    let meta = stat_and_maybe_tighten_unix(&file, uid, policy, tighten_existing)?;
    verify_unix_existing_dir_meta(&meta, &link_meta, uid, policy)?;
    build_unix_contained_dir(file, path, &meta, uid)
}

#[cfg(windows)]
pub(super) fn open_existing_dir_impl(
    path: &Path,
    policy: DirModePolicy,
    tighten_existing: bool,
) -> io::Result<ContainedDirectory> {
    let file = open_dir_nofollow_windows(path)?;
    if tighten_existing {
        tighten_windows_dir_path(path, policy)?;
    }
    verify_windows_dir_policy(path, policy)?;
    Ok(ContainedDirectory {
        file,
        access_path: path.to_path_buf(),
    })
}

#[cfg(not(any(unix, windows)))]
pub(super) fn open_existing_dir_impl(
    path: &Path,
    policy: DirModePolicy,
    tighten_existing: bool,
) -> io::Result<ContainedDirectory> {
    let _ = (policy, tighten_existing);
    let file = open_dir_nofollow_fallback(path)?;
    Ok(ContainedDirectory {
        file,
        access_path: path.to_path_buf(),
    })
}

#[cfg(unix)]
pub(super) fn open_child_os_impl(
    parent: &ContainedDirectory,
    name: &OsStr,
    expected_ino: Option<u64>,
    policy: DirModePolicy,
    tighten: bool,
) -> io::Result<ContainedDirectory> {
    let child_path = parent.access_path.join(name);
    let link_meta = open_verified_dir_link_meta(&child_path)?;
    let file = open_dir_nofollow_unix(&child_path)?;
    let mut meta = file.metadata()?;
    verify_unix_child_dir_meta(parent, &meta, &link_meta, expected_ino)?;
    if tighten {
        tighten_unix_dir_handle(&file, policy)?;
        meta = file.metadata()?;
    }
    verify_unix_existing_dir_meta(&meta, &link_meta, parent.uid, policy)?;
    build_unix_contained_dir(file, &child_path, &meta, parent.uid)
}

#[cfg(unix)]
fn verify_unix_child_dir_meta(
    parent: &ContainedDirectory,
    meta: &Metadata,
    link_meta: &Metadata,
    expected_ino: Option<u64>,
) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    if (meta.dev(), meta.ino()) != (link_meta.dev(), link_meta.ino()) {
        return Err(permission_denied(
            "directory inode changed during traversal",
        ));
    }
    if meta.uid() != parent.uid {
        return Err(permission_denied(
            "directory owner differs from the effective user",
        ));
    }
    if meta.dev() != parent.device {
        return Err(permission_denied("directory crosses filesystem boundary"));
    }
    if expected_ino.is_some_and(|ino| meta.ino() != ino) {
        return Err(permission_denied(
            "directory inode changed during traversal",
        ));
    }
    Ok(())
}

#[cfg(windows)]
pub(super) fn open_child_os_impl(
    parent: &ContainedDirectory,
    name: &OsStr,
    expected_ino: Option<u64>,
    policy: DirModePolicy,
    tighten: bool,
) -> io::Result<ContainedDirectory> {
    let _ = expected_ino;
    verify_anchor_impl(parent)?;
    let child_path = parent.access_path.join(name);
    let file = open_dir_nofollow_windows(&child_path)?;
    if tighten {
        tighten_windows_dir_path(&child_path, policy)?;
    }
    verify_windows_dir_policy(&child_path, policy)?;
    Ok(ContainedDirectory {
        file,
        access_path: child_path,
    })
}

#[cfg(not(any(unix, windows)))]
pub(super) fn open_child_os_impl(
    parent: &ContainedDirectory,
    name: &OsStr,
    expected_ino: Option<u64>,
    policy: DirModePolicy,
    tighten: bool,
) -> io::Result<ContainedDirectory> {
    let _ = (expected_ino, policy, tighten);
    verify_anchor_impl(parent)?;
    let child_path = parent.access_path.join(name);
    let file = open_dir_nofollow_fallback(&child_path)?;
    Ok(ContainedDirectory {
        file,
        access_path: child_path,
    })
}

#[cfg(unix)]
fn current_effective_uid() -> io::Result<u32> {
    super::super::private::effective_uid().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "effective user identity is unavailable",
        )
    })
}
