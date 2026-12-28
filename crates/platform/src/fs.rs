//! Host filesystem primitives.

use std::fs::Metadata;
use std::io;
use std::path::Path;

mod authority_directory;
mod nofollow;
mod path_encoding;
mod private;
mod store_directory;
mod temporary;
#[cfg(test)]
mod tests;

pub use authority_directory::authority_directory;
pub use nofollow::ContainedDirectory;
pub use path_encoding::{decode_path, encode_path};
pub use private::{
    create_private_append_file, directory_allows_execution, effective_user_tag,
    ensure_owned_private_directory, ensure_trusted_artifact, ensure_trusted_temp_parent,
    is_owned_by_effective_user, is_owner_only_writable, open_private_update_file, sync_directory,
    verify_private_neighbor_file,
};
pub use store_directory::{raw_store_environment, store_directory};
pub use temporary::{set_child_temporary_root, temporary_root};

/// Creates an exclusive capture file that Windows removes on close.
///
/// # Errors
///
/// Returns the host error if the path exists or creation fails.
#[cfg(windows)]
pub fn temporary_capture(path: &Path) -> io::Result<std::fs::File> {
    use std::os::windows::fs::OpenOptionsExt as _;

    const FILE_FLAG_DELETE_ON_CLOSE: u32 = 0x0400_0000;
    std::fs::File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .share_mode(0)
        .custom_flags(FILE_FLAG_DELETE_ON_CLOSE)
        .open(path)
}

/// Opens a library for verification, denying writes and deletion on Windows.
///
/// # Errors
///
/// Returns the host error when the library cannot be opened for reading.
pub fn open_library(path: &Path) -> io::Result<std::fs::File> {
    let mut options = std::fs::File::options();
    options.read(true);
    #[cfg(windows)]
    {
        use std::os::windows::fs::OpenOptionsExt as _;
        const FILE_SHARE_READ: u32 = 1;
        options.share_mode(FILE_SHARE_READ);
    }
    options.open(path)
}

/// Reports whether `metadata` is a regular file with any executable mode bit set on Unix.
#[cfg(unix)]
#[must_use]
pub fn is_executable(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    metadata.is_file() && (metadata.permissions().mode() & 0o111 != 0)
}

/// Reports whether `metadata` carries host executable mode bits on non-Unix hosts.
#[cfg(not(unix))]
#[must_use]
pub fn is_executable(metadata: &Metadata) -> bool {
    let _ = metadata;
    false
}

/// Marks `path` executable on this host.
///
/// Unix hosts add execute permission without changing read or write permission.
/// Hosts without executable mode bits verify that `path` exists and otherwise
/// do nothing.
///
/// # Errors
///
/// Returns the host error when `path` or its permissions cannot be inspected or
/// changed.
#[cfg(unix)]
pub fn mark_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(permissions.mode() | 0o111);
    std::fs::set_permissions(path, permissions)
}

/// Marks `path` executable on this host.
///
/// Unix hosts add execute permission without changing read or write permission.
/// Hosts without executable mode bits verify that `path` exists and otherwise
/// do nothing.
///
/// # Errors
///
/// Returns the host error when `path` cannot be inspected.
#[cfg(not(unix))]
pub fn mark_executable(path: &Path) -> io::Result<()> {
    std::fs::metadata(path).map(|_| ())
}

/// Restricts the directory `path` to its owner on this host.
///
/// # Errors
///
/// Returns `InvalidInput` when `path` is not a directory, `Unsupported` on a
/// host with no owner-only directory implementation, or the host error when
/// permissions cannot be inspected or changed.
#[cfg(unix)]
pub fn make_directory_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let metadata = std::fs::metadata(path)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a directory",
        ));
    }
    let mut permissions = metadata.permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(path, permissions)
}

/// Restricts the directory `path` to its owner via a protected DACL on Windows.
///
/// # Errors
///
/// Returns `InvalidInput` when `path` is not a non-reparse directory, or the
/// host error when applying or validating the protected DACL fails.
#[cfg(windows)]
pub fn make_directory_private(path: &Path) -> io::Result<()> {
    nofollow::tighten_windows_private_dir(path)
}

/// Restricts the directory `path` to its owner on this host.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no owner-only directory implementation.
#[cfg(not(any(unix, windows)))]
pub fn make_directory_private(path: &Path) -> io::Result<()> {
    let _ = path;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported host operation",
    ))
}

#[cfg(unix)]
/// Creates the symbolic link `link` referring to `original`.
///
/// The link preserves the caller's target form: a relative `original` stays
/// relative to the directory containing `link`.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no symbolic-link implementation.
pub fn symlink(original: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(original, link)
}

#[cfg(not(unix))]
/// Creates the symbolic link `link` referring to `original`.
///
/// The link preserves the caller's target form: a relative `original` stays
/// relative to the directory containing `link`.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no symbolic-link implementation.
pub fn symlink(original: &Path, link: &Path) -> io::Result<()> {
    let _ = (original, link);
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported host operation",
    ))
}

/// The host device that discards writes and yields end-of-file on reads.
#[must_use]
pub fn null_device() -> &'static Path {
    #[cfg(unix)]
    {
        Path::new("/dev/null")
    }
    #[cfg(windows)]
    {
        Path::new("NUL")
    }
}
