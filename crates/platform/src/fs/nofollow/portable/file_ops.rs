//! Host-specific no-follow regular-file operations for [`ContainedDirectory`].

use std::fs::{File, OpenOptions};
use std::io;
use std::path::Path;

#[cfg(unix)]
use super::permission_denied;
use super::{ContainedDirectory, invalid_input, is_link_or_reparse};

#[cfg(unix)]
pub(in crate::fs::nofollow) fn tighten_open_file_0600(file: &File) -> io::Result<()> {
    super::fchmod_unix(file, 0o600)
}

#[cfg(not(unix))]
pub(in crate::fs::nofollow) fn tighten_open_file_0600(file: &File) -> io::Result<()> {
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
    let _ = (dir, reject_shared_write);
    let meta = file.metadata()?;
    let link_meta = std::fs::symlink_metadata(path)?;
    if is_link_or_reparse(&meta)
        || is_link_or_reparse(&link_meta)
        || !meta.is_file()
        || !link_meta.is_file()
    {
        return Err(invalid_input("target is not a non-symlink regular file"));
    }
    Ok(())
}
