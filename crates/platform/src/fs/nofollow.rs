//! No-follow directory handles with owner and filesystem-device containment.

mod sweep;

use std::fs::File;
use std::io;
use std::path::Path;
#[cfg(target_os = "linux")]
use std::{
    ffi::OsStr,
    fs::{DirBuilder, OpenOptions},
    os::unix::fs::{DirBuilderExt as _, MetadataExt as _, OpenOptionsExt as _},
    path::PathBuf,
    sync::atomic::{AtomicU64, Ordering},
};

#[cfg(target_os = "linux")]
static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);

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

/// An open directory handle that rejects symbolic links and enforces owner and device containment.
#[derive(Debug)]
pub struct ContainedDirectory {
    #[cfg(target_os = "linux")]
    _file: File,
    #[cfg(target_os = "linux")]
    pub(super) fd_path: PathBuf,
    #[cfg(target_os = "linux")]
    pub(super) device: u64,
    #[cfg(target_os = "linux")]
    pub(super) uid: u32,
    #[cfg(not(target_os = "linux"))]
    _private: (),
}

impl ContainedDirectory {
    /// Creates `path` if absent and opens it as a non-symlink containment root directory.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` is a symbolic link, is not a directory, cannot be created,
    /// or the host lacks descriptor-bound no-follow directory support.
    pub fn open_root(path: &Path) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        return open_root_linux(path);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = path;
            Err(unsupported())
        }
    }

    /// Creates direct child directory `name` (mode `0700`) if absent and opens it without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, resolves to a symlink or non-directory,
    /// belongs to another user, or crosses a filesystem boundary.
    pub fn ensure_child(&self, name: &str) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            validate_single_name(name)?;
            create_private_dir_if_absent(&self.fd_path.join(name))?;
            self.open_child(name)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (self, name);
            Err(unsupported())
        }
    }

    /// Opens an existing direct child directory `name` without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, resolves to a symlink or non-directory,
    /// belongs to another user, or crosses a filesystem boundary.
    pub fn open_child(&self, name: &str) -> io::Result<Self> {
        #[cfg(target_os = "linux")]
        {
            validate_single_name(name)?;
            self.open_child_os(OsStr::new(name), None)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (self, name);
            Err(unsupported())
        }
    }

    /// Opens or creates a private (`0600`) regular file `name` inside this directory without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, resolves to a symlink, non-regular file, or multi-link inode,
    /// belongs to another user, or crosses a filesystem boundary.
    pub fn open_private_file(&self, name: &str) -> io::Result<File> {
        #[cfg(target_os = "linux")]
        {
            validate_single_name(name)?;
            let file = OpenOptions::new()
                .create(true)
                .truncate(false)
                .read(true)
                .write(true)
                .mode(0o600)
                .custom_flags(nofollow_flag())
                .open(self.fd_path.join(name))?;
            self.verify_regular_file(&file)?;
            Ok(file)
        }
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (self, name);
            Err(unsupported())
        }
    }

    /// Atomically writes `bytes` to `name` inside this directory and returns an open read-only handle.
    ///
    /// # Errors
    ///
    /// Returns an error if temporary creation, write, `fsync`, rename, or no-follow reopen fails.
    pub fn write_atomic_file(&self, name: &str, bytes: &[u8]) -> io::Result<File> {
        #[cfg(target_os = "linux")]
        return self.write_atomic_linux(name, bytes);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = (self, name, bytes);
            Err(unsupported())
        }
    }

    #[cfg(target_os = "linux")]
    fn write_atomic_linux(&self, name: &str, bytes: &[u8]) -> io::Result<File> {
        validate_single_name(name)?;
        let (mut temp_file, temp_path) = create_temp_file(&self.fd_path, name)?;
        if write_and_sync(&mut temp_file, bytes).is_err() {
            drop(temp_file);
            let _ = std::fs::remove_file(&temp_path);
            return Err(io::Error::other("atomic temp write failed"));
        }
        drop(temp_file);
        let destination = self.fd_path.join(name);
        rename_or_cleanup(&temp_path, &destination)?;
        let reopened = OpenOptions::new()
            .read(true)
            .custom_flags(nofollow_flag())
            .open(&destination)?;
        self.verify_regular_file(&reopened)?;
        Ok(reopened)
    }

    #[cfg(target_os = "linux")]
    pub(super) fn open_child_os(
        &self,
        name: &OsStr,
        expected_ino: Option<u64>,
    ) -> io::Result<Self> {
        let file = open_dir_nofollow(&self.fd_path.join(name))?;
        let meta = file.metadata()?;
        if meta.uid() != self.uid {
            return Err(permission_denied(
                "directory owner differs from the effective user",
            ));
        }
        if meta.dev() != self.device {
            return Err(permission_denied("directory crosses filesystem boundary"));
        }
        if expected_ino.is_some_and(|ino| meta.ino() != ino) {
            return Err(permission_denied(
                "directory inode changed during traversal",
            ));
        }
        let fd_path = crate::process::descriptor_path(&file)?;
        Ok(Self {
            _file: file,
            fd_path,
            device: self.device,
            uid: self.uid,
        })
    }

    #[cfg(target_os = "linux")]
    fn verify_regular_file(&self, file: &File) -> io::Result<()> {
        let meta = file.metadata()?;
        if !meta.is_file() || meta.nlink() != 1 {
            return Err(invalid_input("target is not a single-link regular file"));
        }
        if meta.uid() != self.uid {
            return Err(permission_denied(
                "file owner differs from the effective user",
            ));
        }
        Ok(())
    }
}

#[cfg(target_os = "linux")]
fn create_private_dir_if_absent(path: &Path) -> io::Result<()> {
    match DirBuilder::new().mode(0o700).create(path) {
        Ok(()) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => Ok(()),
        Err(err) => Err(err),
    }
}

#[cfg(target_os = "linux")]
fn write_and_sync(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    use std::io::Write as _;

    file.write_all(bytes)?;
    file.sync_all()
}

#[cfg(target_os = "linux")]
fn rename_or_cleanup(temp_path: &Path, destination: &Path) -> io::Result<()> {
    if let Err(err) = std::fs::rename(temp_path, destination) {
        let _ = std::fs::remove_file(temp_path);
        return Err(err);
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn create_temp_file(fd_path: &Path, base: &str) -> io::Result<(File, PathBuf)> {
    let pid = crate::process::current_process_id();
    for _ in 0..64 {
        let seq = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let candidate = fd_path.join(format!(".tmp-{base}-{pid}-{seq}"));
        if let Some(file) = try_open_new_temp(&candidate) {
            return Ok((file, candidate));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "exhausted temporary file candidates",
    ))
}

#[cfg(target_os = "linux")]
fn try_open_new_temp(path: &Path) -> Option<File> {
    OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .custom_flags(nofollow_flag())
        .open(path)
        .ok()
}

#[cfg(target_os = "linux")]
fn open_root_linux(path: &Path) -> io::Result<ContainedDirectory> {
    ensure_non_symlink_root(path)?;
    let file = open_dir_nofollow(path)?;
    let meta = file.metadata()?;
    let uid = current_effective_uid()?;
    let fd_path = crate::process::descriptor_path(&file)?;
    Ok(ContainedDirectory {
        _file: file,
        fd_path,
        device: meta.dev(),
        uid,
    })
}

#[cfg(target_os = "linux")]
fn ensure_non_symlink_root(path: &Path) -> io::Result<()> {
    match std::fs::symlink_metadata(path) {
        Ok(meta) if meta.file_type().is_symlink() => Err(invalid_input("root path is a symlink")),
        Ok(_) => Ok(()),
        Err(err) if err.kind() == io::ErrorKind::NotFound => std::fs::create_dir_all(path),
        Err(err) => Err(err),
    }
}

#[cfg(target_os = "linux")]
fn open_dir_nofollow(path: &Path) -> io::Result<File> {
    OpenOptions::new()
        .read(true)
        .custom_flags(dir_nofollow_flags())
        .open(path)
}

#[cfg(target_os = "linux")]
fn validate_single_name(name: &str) -> io::Result<()> {
    if name.is_empty()
        || name == "."
        || name == ".."
        || name.contains('/')
        || name.contains('\\')
        || name.contains('\0')
    {
        return Err(invalid_input("invalid single-component entry name"));
    }
    Ok(())
}

#[cfg(target_os = "linux")]
fn current_effective_uid() -> io::Result<u32> {
    super::private::effective_uid().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "effective user identity is unavailable",
        )
    })
}

#[cfg(target_os = "linux")]
fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

#[cfg(target_os = "linux")]
fn permission_denied(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}

#[cfg(not(target_os = "linux"))]
pub(super) fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "host no-follow directory primitive is not implemented",
    )
}
