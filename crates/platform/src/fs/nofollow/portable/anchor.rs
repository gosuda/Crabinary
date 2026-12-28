//! Host-specific directory handle opening and anchor verification for [`ContainedDirectory`].

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

#[cfg(not(target_os = "linux"))]
use super::super::permission_denied;
use super::super::{ContainedDirectory, invalid_input};

#[cfg(target_os = "linux")]
pub(super) const fn nofollow_flag() -> i32 {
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
pub(super) const fn nofollow_flag() -> i32 {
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

#[cfg(target_os = "linux")]
pub(super) fn build_unix_contained_dir(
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
pub(super) fn build_unix_contained_dir(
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

#[cfg(target_os = "linux")]
pub(in crate::fs::nofollow) fn verify_anchor_impl(dir: &ContainedDirectory) -> io::Result<()> {
    if !dir.file.metadata()?.is_dir() {
        return Err(invalid_input("directory handle is invalid"));
    }
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(in crate::fs::nofollow) fn verify_anchor_impl(dir: &ContainedDirectory) -> io::Result<()> {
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
pub(in crate::fs::nofollow) fn verify_anchor_impl(dir: &ContainedDirectory) -> io::Result<()> {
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
pub(super) fn open_dir_nofollow_unix(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt as _;

    OpenOptions::new()
        .read(true)
        .custom_flags(dir_nofollow_flags())
        .open(path)
}

#[cfg(windows)]
pub(super) fn open_dir_nofollow_windows(path: &Path) -> io::Result<File> {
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
pub(super) fn open_dir_nofollow_fallback(path: &Path) -> io::Result<File> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() || !link_meta.is_dir() {
        return Err(invalid_input(
            "directory path is a symlink or non-directory",
        ));
    }
    File::open(path)
}

#[cfg(windows)]
pub(in crate::fs::nofollow) fn is_link_or_reparse(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(not(windows))]
pub(in crate::fs::nofollow) fn is_link_or_reparse(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}
