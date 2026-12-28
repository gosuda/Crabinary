//! Host-specific no-follow directory primitives for [`ContainedDirectory`].

mod file_ops;
mod windows_acl;

use std::ffi::OsStr;
#[cfg(unix)]
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

pub(in crate::fs) use self::file_ops::is_link_or_reparse;
#[cfg(not(unix))]
use self::file_ops::open_dir_nofollow_windows;
#[cfg(not(unix))]
pub(in crate::fs) use self::file_ops::verify_non_unix_owner_only_file;
pub(super) use self::file_ops::{
    open_file_options_nofollow, tighten_open_file_0600, verify_regular_file_impl,
};
#[cfg(windows)]
pub(in crate::fs) use self::windows_acl::current_windows_sid_tag;
use super::{ChildMode, ContainedDirectory, OpenDirPolicy, invalid_input, permission_denied};

#[cfg(target_os = "linux")]
const fn nofollow_flag() -> i32 {
    if cfg!(any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )) {
        0x8000
    } else {
        0x20000
    }
}

#[cfg(target_os = "linux")]
const fn dir_nofollow_flags() -> i32 {
    let dir = if cfg!(any(
        target_arch = "aarch64",
        target_arch = "arm",
        target_arch = "powerpc",
        target_arch = "powerpc64"
    )) {
        0x4000
    } else {
        0x10000
    };
    dir | nofollow_flag()
}

#[cfg(all(unix, not(target_os = "linux")))]
const fn nofollow_flag() -> i32 {
    0x0100
}

#[cfg(all(unix, not(target_os = "linux")))]
const fn dir_nofollow_flags() -> i32 {
    let dir = if cfg!(any(target_os = "macos", target_os = "ios")) {
        0x0010_0000
    } else if cfg!(target_os = "netbsd") {
        0x0020_0000
    } else {
        0x0002_0000
    };
    dir | nofollow_flag()
}

pub(super) fn ensure_non_symlink_root(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if is_link_or_reparse(&meta) => Err(invalid_input("root path is a symlink")),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => create_missing_root_dir(path),
        Err(err) => Err(err),
    }
}

fn create_missing_root_dir(path: &Path) -> io::Result<()> {
    std::fs::create_dir_all(path)?;
    #[cfg(unix)]
    strip_shared_write_bits_unix(path)?;
    Ok(())
}

#[cfg(unix)]
fn strip_shared_write_bits_unix(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let dir_file = open_dir_nofollow_unix(path)?;
    let mode = dir_file.metadata()?.permissions().mode();
    if mode & 0o022 != 0 {
        fchmod_unix(&dir_file, mode & !0o022)?;
    }
    Ok(())
}

pub(super) fn create_child_dir(path: &Path, mode: ChildMode) -> io::Result<()> {
    match mode {
        ChildMode::Private0700 | ChildMode::VerifyPrivate0700 => create_dir_0700(path, true),
        ChildMode::OwnerWritable => create_dir_owner_writable(path),
        ChildMode::Preserve => create_dir_preserve(path),
    }
}

fn create_dir_preserve(path: &Path) -> io::Result<()> {
    match std::fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(unix)]
fn create_dir_owner_writable(path: &Path) -> io::Result<()> {
    create_dir_0700(path, true)
}

#[cfg(windows)]
fn create_dir_owner_writable(path: &Path) -> io::Result<()> {
    windows_acl::ensure_owner_writable_dir_windows(path)
}

#[cfg(not(any(unix, windows)))]
fn create_dir_owner_writable(path: &Path) -> io::Result<()> {
    create_dir_preserve(path)
}

#[cfg(unix)]
pub(super) fn create_dir_0700(path: &Path, allow_existing: bool) -> io::Result<()> {
    use std::os::unix::fs::DirBuilderExt as _;

    match std::fs::DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => tighten_created_dir_path_0700(path),
        Err(err) if allow_existing && err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(windows)]
pub(super) fn create_dir_0700(path: &Path, allow_existing: bool) -> io::Result<()> {
    windows_acl::create_private_dir_windows(path, allow_existing)
}

#[cfg(not(any(unix, windows)))]
pub(super) fn create_dir_0700(path: &Path, allow_existing: bool) -> io::Result<()> {
    match std::fs::create_dir(path) {
        Ok(()) => Ok(()),
        Err(err) if allow_existing && err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(unix)]
fn tighten_created_dir_path_0700(path: &Path) -> io::Result<()> {
    let dir_file = open_dir_nofollow_unix(path)?;
    fchmod_unix(&dir_file, 0o700)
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
    policy: OpenDirPolicy,
) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    if (meta.dev(), meta.ino()) != (link_meta.dev(), link_meta.ino()) {
        return Err(permission_denied("directory inode changed during open"));
    }
    let mask = match policy {
        OpenDirPolicy::AnyOwned => return Ok(()),
        OpenDirPolicy::OwnerWritable => 0o022,
        OpenDirPolicy::Private0700 => 0o077,
    };
    if meta.uid() != uid || meta.permissions().mode() & mask != 0 {
        return Err(permission_denied(
            "directory permissions violate containment policy",
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn open_existing_dir_impl(
    path: &Path,
    policy: OpenDirPolicy,
) -> io::Result<ContainedDirectory> {
    let link_meta = open_verified_dir_link_meta(path)?;
    let file = open_dir_nofollow_unix(path)?;
    let meta = file.metadata()?;
    let uid = current_effective_uid()?;
    verify_unix_existing_dir_meta(&meta, &link_meta, uid, policy)?;
    build_unix_contained_dir(file, path, &meta, uid)
}

#[cfg(not(unix))]
pub(super) fn open_existing_dir_impl(
    path: &Path,
    policy: OpenDirPolicy,
) -> io::Result<ContainedDirectory> {
    let file = open_dir_nofollow_windows(path)?;
    #[cfg(windows)]
    windows_acl::verify_dir_policy_windows(path, policy)?;
    #[cfg(not(windows))]
    let _ = policy;
    Ok(ContainedDirectory {
        file,
        access_path: path.to_path_buf(),
    })
}

#[cfg(target_os = "linux")]
fn build_unix_contained_dir(
    file: File,
    path: &Path,
    meta: &Metadata,
    uid: u32,
) -> io::Result<ContainedDirectory> {
    use std::os::unix::fs::MetadataExt as _;

    let _ = path;
    let access_path = crate::process::descriptor_path(&file)?;
    Ok(ContainedDirectory {
        file,
        access_path,
        device: meta.dev(),
        uid,
    })
}

#[cfg(all(unix, not(target_os = "linux")))]
fn build_unix_contained_dir(
    file: File,
    path: &Path,
    meta: &Metadata,
    uid: u32,
) -> io::Result<ContainedDirectory> {
    use std::os::unix::fs::MetadataExt as _;

    let access_path = path.canonicalize()?;
    Ok(ContainedDirectory {
        file,
        access_path,
        device: meta.dev(),
        inode: meta.ino(),
        uid,
    })
}

#[cfg(unix)]
fn apply_unix_child_dir_mode(file: &File, meta: &Metadata, mode: ChildMode) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let bits = meta.permissions().mode();
    match mode {
        ChildMode::Private0700 => fchmod_unix(file, 0o700),
        ChildMode::VerifyPrivate0700 if bits & 0o077 != 0 => Err(permission_denied(
            "private child directory permits non-owner access",
        )),
        ChildMode::OwnerWritable if bits & 0o022 != 0 => fchmod_unix(file, bits & !0o022),
        ChildMode::VerifyPrivate0700 | ChildMode::OwnerWritable | ChildMode::Preserve => Ok(()),
    }
}

#[cfg(unix)]
pub(super) fn open_child_os_impl(
    parent: &ContainedDirectory,
    name: &OsStr,
    expected_ino: Option<u64>,
    mode: ChildMode,
) -> io::Result<ContainedDirectory> {
    let child_path = parent.access_path.join(name);
    let link_meta = open_verified_dir_link_meta(&child_path)?;
    let file = open_dir_nofollow_unix(&child_path)?;
    let meta = file.metadata()?;
    verify_unix_child_dir_meta(parent, &meta, &link_meta, expected_ino)?;
    apply_unix_child_dir_mode(&file, &meta, mode)?;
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

    if (meta.dev(), meta.ino()) != (link_meta.dev(), link_meta.ino())
        || expected_ino.is_some_and(|ino| meta.ino() != ino)
    {
        return Err(permission_denied(
            "directory inode changed during traversal",
        ));
    }
    if meta.uid() != parent.uid || meta.dev() != parent.device {
        return Err(permission_denied(
            "directory owner or device boundary mismatch",
        ));
    }
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn open_child_os_impl(
    parent: &ContainedDirectory,
    name: &OsStr,
    expected_ino: Option<u64>,
    mode: ChildMode,
) -> io::Result<ContainedDirectory> {
    let _ = expected_ino;
    verify_anchor_impl(parent)?;
    let child_path = parent.access_path.join(name);
    let file = open_dir_nofollow_windows(&child_path)?;
    #[cfg(windows)]
    windows_acl::apply_child_dir_mode_windows(&child_path, mode)?;
    #[cfg(not(windows))]
    let _ = mode;
    Ok(ContainedDirectory {
        file,
        access_path: child_path,
    })
}

#[cfg(target_os = "linux")]
pub(super) fn verify_anchor_impl(dir: &ContainedDirectory) -> io::Result<()> {
    if !dir.file.metadata()?.is_dir() {
        return Err(invalid_input("directory handle is invalid"));
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(super) fn verify_anchor_impl(dir: &ContainedDirectory) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    let open_meta = dir.file.metadata()?;
    let link_meta = std::fs::symlink_metadata(&dir.access_path)?;
    let valid = !link_meta.file_type().is_symlink()
        && link_meta.is_dir()
        && (open_meta.dev(), open_meta.ino(), open_meta.uid()) == (dir.device, dir.inode, dir.uid)
        && (link_meta.dev(), link_meta.ino(), link_meta.uid()) == (dir.device, dir.inode, dir.uid);
    if !valid {
        return Err(permission_denied("contained directory anchor changed"));
    }
    Ok(())
}

#[cfg(not(unix))]
pub(super) fn verify_anchor_impl(dir: &ContainedDirectory) -> io::Result<()> {
    let open_meta = dir.file.metadata()?;
    let link_meta = std::fs::symlink_metadata(&dir.access_path)?;
    if is_link_or_reparse(&open_meta)
        || is_link_or_reparse(&link_meta)
        || !open_meta.is_dir()
        || !link_meta.is_dir()
    {
        return Err(permission_denied("contained directory anchor changed"));
    }
    Ok(())
}

#[cfg(unix)]
fn open_dir_nofollow_unix(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;

    OpenOptions::new()
        .read(true)
        .custom_flags(dir_nofollow_flags())
        .open(path)
}

#[cfg(unix)]
fn current_effective_uid() -> io::Result<u32> {
    super::super::private::effective_uid()
        .ok_or_else(|| io::Error::new(io::ErrorKind::Unsupported, "uid unavailable"))
}
