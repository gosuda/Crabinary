//! Host-specific no-follow regular-file operations for [`ContainedDirectory`].

use std::fs::{File, Metadata, OpenOptions};
use std::io;
use std::path::Path;

use super::{ContainedDirectory, invalid_input, permission_denied};

#[cfg(unix)]
pub(in crate::fs::nofollow) fn tighten_open_file_0600(path: &Path, file: &File) -> io::Result<()> {
    let _ = path;
    super::fchmod_unix(file, 0o600)
}

#[cfg(windows)]
pub(in crate::fs::nofollow) fn tighten_open_file_0600(path: &Path, file: &File) -> io::Result<()> {
    let _ = file;
    super::windows_acl::tighten_file_0600_windows(path)
}

#[cfg(not(any(unix, windows)))]
pub(in crate::fs::nofollow) fn tighten_open_file_0600(path: &Path, file: &File) -> io::Result<()> {
    let _ = path;
    file.metadata().map(|_| ())
}

fn ensure_path_not_symlink(path: &Path, allow_missing: bool) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(link_meta) if is_link_or_reparse(&link_meta) => {
            Err(invalid_input("file path is a symbolic link"))
        }
        Ok(_) => Ok(()),
        Err(err) if allow_missing && err.kind() == io::ErrorKind::NotFound => Ok(()),
        Err(err) => Err(err),
    }
}

pub(in crate::fs::nofollow) fn open_file_options_nofollow(
    path: &Path,
    flags: (bool, bool, bool, bool, bool),
) -> io::Result<File> {
    let (read, write, create, create_new, append) = flags;
    ensure_path_not_symlink(path, create || create_new)?;
    let mut opts = OpenOptions::new();
    opts.read(read)
        .write(write)
        .create(create)
        .create_new(create_new)
        .append(append)
        .truncate(false);
    apply_host_file_nofollow_flags(&mut opts);
    opts.open(path)
}

#[cfg(unix)]
fn apply_host_file_nofollow_flags(opts: &mut OpenOptions) {
    use std::os::unix::fs::OpenOptionsExt as _;

    opts.mode(0o600).custom_flags(super::nofollow_flag());
}

#[cfg(windows)]
fn apply_host_file_nofollow_flags(opts: &mut OpenOptions) {
    use std::os::windows::fs::OpenOptionsExt as _;

    const FILE_FLAG_OPEN_REPARSE_POINT: u32 = 0x0020_0000;
    opts.custom_flags(FILE_FLAG_OPEN_REPARSE_POINT);
}

#[cfg(not(any(unix, windows)))]
fn apply_host_file_nofollow_flags(opts: &mut OpenOptions) {
    let _ = opts;
}

#[cfg(unix)]
pub(in crate::fs::nofollow) fn verify_regular_file_impl(
    dir: &ContainedDirectory,
    path: &Path,
    file: &File,
    reject_shared_write: bool,
) -> io::Result<()> {
    use std::os::unix::fs::{MetadataExt as _, PermissionsExt as _};

    #[cfg(target_os = "linux")]
    let _ = path;
    let meta = file.metadata()?;
    if !meta.is_file() || meta.nlink() != 1 {
        return Err(invalid_input("target is not a single-link regular file"));
    }
    if meta.uid() != dir.uid {
        return Err(permission_denied(
            "file owner differs from the effective user",
        ));
    }
    if reject_shared_write && meta.permissions().mode() & 0o022 != 0 {
        return Err(permission_denied(
            "private file permits group or world writes",
        ));
    }
    #[cfg(all(unix, not(target_os = "linux")))]
    verify_same_unix_file_node(path, &meta)?;
    Ok(())
}

#[cfg(all(unix, not(target_os = "linux")))]
fn verify_same_unix_file_node(path: &Path, meta: &std::fs::Metadata) -> io::Result<()> {
    use std::os::unix::fs::MetadataExt as _;

    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink()
        || (link_meta.dev(), link_meta.ino()) != (meta.dev(), meta.ino())
    {
        return Err(permission_denied("file node changed during open"));
    }
    Ok(())
}

#[cfg(not(unix))]
pub(in crate::fs::nofollow) fn verify_regular_file_impl(
    dir: &ContainedDirectory,
    path: &Path,
    file: &File,
    reject_shared_write: bool,
) -> io::Result<()> {
    let _ = dir;
    let meta = file.metadata()?;
    let link_meta = std::fs::symlink_metadata(path)?;
    if is_link_or_reparse(&meta)
        || is_link_or_reparse(&link_meta)
        || !meta.is_file()
        || !link_meta.is_file()
    {
        return Err(invalid_input("target is not a non-symlink regular file"));
    }
    #[cfg(windows)]
    if reject_shared_write {
        super::windows_acl::verify_file_owner_only_writable_windows(path)?;
    }
    #[cfg(not(windows))]
    let _ = reject_shared_write;
    Ok(())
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
pub(super) fn open_dir_nofollow_windows(path: &Path) -> io::Result<File> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if link_meta.file_type().is_symlink() || !link_meta.is_dir() {
        return Err(invalid_input(
            "directory path is a symlink or non-directory",
        ));
    }
    File::open(path)
}

#[cfg(windows)]
pub(in crate::fs) fn is_link_or_reparse(meta: &Metadata) -> bool {
    use std::os::windows::fs::MetadataExt as _;

    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x0400;
    meta.file_type().is_symlink() || (meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0)
}

#[cfg(not(windows))]
pub(in crate::fs) fn is_link_or_reparse(meta: &Metadata) -> bool {
    meta.file_type().is_symlink()
}

#[cfg(not(unix))]
pub(in crate::fs) fn verify_non_unix_owner_only_file(
    path: &Path,
    metadata: &Metadata,
) -> io::Result<()> {
    let link_meta = std::fs::symlink_metadata(path)?;
    if is_link_or_reparse(&link_meta)
        || is_link_or_reparse(metadata)
        || !link_meta.is_file()
        || !metadata.is_file()
    {
        return Err(permission_denied(
            "file path is a symlink or non-regular file",
        ));
    }
    #[cfg(windows)]
    super::windows_acl::verify_file_owner_only_writable_windows(path)?;
    Ok(())
}
