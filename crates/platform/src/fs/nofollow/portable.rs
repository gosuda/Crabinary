//! Host-specific no-follow directory primitives for [`ContainedDirectory`].

mod file_ops;

use std::ffi::OsStr;
use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

pub(super) use self::file_ops::{
    open_file_options_nofollow, tighten_open_file_0600, verify_regular_file_impl,
};
use super::{ContainedDirectory, invalid_input, permission_denied};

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
        Err(err) if err.kind() == io::ErrorKind::NotFound => std::fs::create_dir_all(path),
        Err(err) => Err(err),
    }
}

pub(super) fn create_dir_0700(path: &Path, allow_existing: bool) -> io::Result<()> {
    #[cfg(unix)]
    let created = {
        use std::os::unix::fs::DirBuilderExt as _;
        std::fs::DirBuilder::new().mode(0o700).create(path)
    };
    #[cfg(not(unix))]
    let created = std::fs::create_dir(path);
    match created {
        Ok(()) => tighten_created_dir_path_0700(path),
        Err(err) if allow_existing && err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(unix)]
fn tighten_created_dir_path_0700(path: &Path) -> io::Result<()> {
    let dir_file = open_dir_nofollow_unix(path)?;
    fchmod_unix(&dir_file, 0o700)
}

#[cfg(not(unix))]
fn tighten_created_dir_path_0700(path: &Path) -> io::Result<()> {
    std::fs::metadata(path).map(|_| ())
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
    require_private: bool,
) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    if (meta.dev(), meta.ino()) != (link_meta.dev(), link_meta.ino()) {
        return Err(permission_denied("directory inode changed during open"));
    }
    if !require_private {
        return Ok(());
    }
    if meta.uid() != uid || meta.permissions().mode() & 0o077 != 0 {
        return Err(permission_denied(
            "directory is not private to effective user",
        ));
    }
    Ok(())
}

#[cfg(unix)]
pub(super) fn open_existing_dir_impl(
    path: &Path,
    require_private: bool,
) -> io::Result<ContainedDirectory> {
    let link_meta = open_verified_dir_link_meta(path)?;
    let file = open_dir_nofollow_unix(path)?;
    let meta = file.metadata()?;
    let uid = current_effective_uid()?;
    verify_unix_existing_dir_meta(&meta, &link_meta, uid, require_private)?;
    build_unix_contained_dir(file, path, &meta, uid)
}

#[cfg(not(unix))]
pub(super) fn open_existing_dir_impl(
    path: &Path,
    require_private: bool,
) -> io::Result<ContainedDirectory> {
    let _ = require_private;
    let file = open_dir_nofollow_windows(path)?;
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
pub(super) fn open_child_os_impl(
    parent: &ContainedDirectory,
    name: &OsStr,
    expected_ino: Option<u64>,
    tighten_private: bool,
) -> io::Result<ContainedDirectory> {
    let child_path = parent.access_path.join(name);
    let link_meta = open_verified_dir_link_meta(&child_path)?;
    let file = open_dir_nofollow_unix(&child_path)?;
    let meta = file.metadata()?;
    verify_unix_child_dir_meta(parent, &meta, &link_meta, expected_ino)?;
    if tighten_private {
        fchmod_unix(&file, 0o700)?;
    }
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

#[cfg(not(unix))]
pub(super) fn open_child_os_impl(
    parent: &ContainedDirectory,
    name: &OsStr,
    expected_ino: Option<u64>,
    tighten_private: bool,
) -> io::Result<ContainedDirectory> {
    let _ = (expected_ino, tighten_private);
    verify_anchor_impl(parent)?;
    let child_path = parent.access_path.join(name);
    let file = open_dir_nofollow_windows(&child_path)?;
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

#[cfg(windows)]
fn open_dir_nofollow_windows(path: &Path) -> io::Result<File> {
    use std::os::windows::fs::OpenOptionsExt as _;

    const FILE_SHARE_READ_WRITE: u32 = 1 | 2;
    const DIR_REPARSE_FLAGS: u32 = 0x0200_0000 | 0x0020_0000;
    let link_meta = std::fs::symlink_metadata(path)?;
    if is_link_or_reparse(&link_meta) || !link_meta.is_dir() {
        return Err(invalid_input(
            "directory path is a symlink or non-directory",
        ));
    }
    let file = OpenOptions::new()
        .read(true)
        .share_mode(FILE_SHARE_READ_WRITE)
        .custom_flags(DIR_REPARSE_FLAGS)
        .open(path)?;
    let meta = file.metadata()?;
    if is_link_or_reparse(&meta) || !meta.is_dir() {
        return Err(invalid_input(
            "opened handle is a reparse point or non-directory",
        ));
    }
    Ok(file)
}

#[cfg(not(any(unix, windows)))]
fn open_dir_nofollow_windows(path: &Path) -> io::Result<File> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() || !link_meta.is_dir() {
        return Err(invalid_input(
            "directory path is a symlink or non-directory",
        ));
    }
    File::open(path)
}

#[cfg(windows)]
pub(super) fn is_link_or_reparse(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(not(windows))]
pub(super) fn is_link_or_reparse(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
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
