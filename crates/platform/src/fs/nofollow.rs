//! No-follow directory handles with owner and filesystem-device containment across supported hosts.

mod portable;
mod sweep;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

#[cfg(windows)]
pub(super) use portable::current_windows_sid_tag;
use portable::{
    create_child_dir, create_dir_0700, ensure_non_symlink_root, open_child_os_impl,
    open_existing_dir_impl, open_file_options_nofollow, tighten_open_file_0600, verify_anchor_impl,
    verify_regular_file_impl,
};
#[cfg(not(unix))]
pub(super) use portable::{is_link_or_reparse, verify_non_unix_owner_only_file};

static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum ChildMode {
    Private0700,
    VerifyPrivate0700,
    OwnerWritable,
    Preserve,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(super) enum OpenDirPolicy {
    AnyOwned,
    OwnerWritable,
    Private0700,
}

/// An open directory handle that rejects symbolic links and enforces owner and device containment.
#[derive(Debug)]
pub struct ContainedDirectory {
    pub(super) file: File,
    pub(super) access_path: PathBuf,
    #[cfg(unix)]
    pub(super) device: u64,
    #[cfg(all(unix, not(target_os = "linux")))]
    pub(super) inode: u64,
    #[cfg(unix)]
    pub(super) uid: u32,
}

impl ContainedDirectory {
    /// Creates `path` if absent and opens it as a non-symlink containment root directory.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` is a symbolic link, is not a directory, or cannot be created.
    pub fn open_root(path: &Path) -> io::Result<Self> {
        ensure_non_symlink_root(path)?;
        open_existing_dir_impl(path, OpenDirPolicy::AnyOwned)
    }

    /// Opens an existing non-symlink directory owned exclusively (`0700` on Unix; protected owner DACL on Windows).
    ///
    /// # Errors
    ///
    /// Returns an error if `path` does not exist, is a symlink, belongs to another user, or permits non-owner access.
    pub fn open_existing_private(path: &Path) -> io::Result<Self> {
        open_existing_dir_impl(path, OpenDirPolicy::Private0700)
    }

    /// Opens an existing non-symlink directory owned by the effective user that denies non-owner writes.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` does not exist, is a symlink, belongs to another user, or permits group/world writes.
    pub fn open_existing_owner_writable(path: &Path) -> io::Result<Self> {
        open_existing_dir_impl(path, OpenDirPolicy::OwnerWritable)
    }

    /// Atomically creates a brand-new `0700` direct child `name` under `parent` and opens it as a private directory.
    ///
    /// # Errors
    ///
    /// Returns `AlreadyExists` if `name` already exists, or an I/O error on invalid names, symlinks, or untrusted ownership.
    pub fn create_new_private_child(parent: &Path, name: &str) -> io::Result<Self> {
        validate_single_name(name)?;
        let candidate = parent.join(name);
        create_dir_0700(&candidate, false)?;
        open_existing_dir_impl(&candidate, OpenDirPolicy::Private0700)
    }

    /// Creates direct child directory `name` (mode `0700`) if absent and opens it without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, resolves to a symlink or non-directory,
    /// belongs to another user, or crosses a filesystem boundary.
    pub fn ensure_child(&self, name: &str) -> io::Result<Self> {
        self.ensure_child_with_mode(name, ChildMode::Private0700)
    }

    /// Creates direct child directory `name` (mode `0700` if new) while preserving existing owner-only-writable modes
    /// (such as `0755`) so collaborator read access is not revoked.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, a symlink, foreign-owned, or writable by group/others.
    pub fn ensure_owner_writable_child(&self, name: &str) -> io::Result<Self> {
        self.ensure_child_with_mode(name, ChildMode::OwnerWritable)
    }

    /// Creates direct child directory `name` if absent without restricting existing shared permissions.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, resolves to a symlink or non-directory,
    /// belongs to another user, or crosses a filesystem boundary.
    pub fn ensure_shared_child(&self, name: &str) -> io::Result<Self> {
        self.ensure_child_with_mode(name, ChildMode::Preserve)
    }

    fn ensure_child_with_mode(&self, name: &str, mode: ChildMode) -> io::Result<Self> {
        validate_single_name(name)?;
        verify_anchor_impl(self)?;
        create_child_dir(&self.access_path.join(name), mode)?;
        open_child_os_impl(self, OsStr::new(name), None, mode)
    }

    /// Returns the verified access path for this open directory handle.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.access_path
    }

    /// Opens an existing direct child directory `name` without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, resolves to a symlink or non-directory,
    /// belongs to another user, or crosses a filesystem boundary.
    pub fn open_child(&self, name: &str) -> io::Result<Self> {
        validate_single_name(name)?;
        verify_anchor_impl(self)?;
        open_child_os_impl(self, OsStr::new(name), None, ChildMode::Preserve)
    }

    /// Opens an existing owner-private (`0700`) direct child directory `name` without modifying it.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, missing, a symlink, foreign-owned, or accessible to non-owners.
    pub fn open_private_child(&self, name: &str) -> io::Result<Self> {
        validate_single_name(name)?;
        verify_anchor_impl(self)?;
        open_child_os_impl(self, OsStr::new(name), None, ChildMode::VerifyPrivate0700)
    }

    /// Opens or creates a private (`0600`) regular file `name` inside this directory without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, resolves to a symlink, non-regular file, or multi-link inode,
    /// or belongs to another user.
    pub fn open_private_file(&self, name: &str) -> io::Result<File> {
        open_private_file_impl(self, name)
    }

    /// Opens an existing private regular file `name` read-only without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, missing, a symlink, multi-link, foreign-owned, or group/world-writable.
    pub fn open_readonly_file(&self, name: &str) -> io::Result<File> {
        open_readonly_file_impl(self, name)
    }

    /// Reads all bytes from an existing private regular file `name` without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if opening or reading `name` fails.
    pub fn read_private_file(&self, name: &str) -> io::Result<Vec<u8>> {
        let mut file = open_readonly_file_impl(self, name)?;
        let mut out = Vec::new();
        file.read_to_end(&mut out)?;
        Ok(out)
    }

    /// Appends `bytes` to a private (`0600`) regular file `name` inside this directory without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` resolves to a symlink, non-regular file, multi-link inode, or foreign owner.
    pub fn append_private_file(&self, name: &str, bytes: &[u8]) -> io::Result<()> {
        append_private_file_impl(self, name, bytes)
    }

    /// Atomically writes `bytes` to `name` inside this directory and returns an open read-only handle.
    ///
    /// # Errors
    ///
    /// Returns an error if temporary creation, write, `fsync`, rename, or no-follow reopen fails.
    pub fn write_atomic_file(&self, name: &str, bytes: &[u8]) -> io::Result<File> {
        write_atomic_impl(self, name, bytes)
    }
}

fn open_private_file_impl(dir: &ContainedDirectory, name: &str) -> io::Result<File> {
    validate_single_name(name)?;
    verify_anchor_impl(dir)?;
    let target = dir.access_path.join(name);
    let file = open_file_options_nofollow(&target, (true, true, true, false, false))?;
    verify_regular_file_impl(dir, &target, &file, false)?;
    tighten_open_file_0600(&target, &file)?;
    Ok(file)
}

fn open_readonly_file_impl(dir: &ContainedDirectory, name: &str) -> io::Result<File> {
    validate_single_name(name)?;
    verify_anchor_impl(dir)?;
    let target = dir.access_path.join(name);
    let file = open_file_options_nofollow(&target, (true, false, false, false, false))?;
    verify_regular_file_impl(dir, &target, &file, true)?;
    Ok(file)
}

fn append_private_file_impl(dir: &ContainedDirectory, name: &str, bytes: &[u8]) -> io::Result<()> {
    validate_single_name(name)?;
    verify_anchor_impl(dir)?;
    let target = dir.access_path.join(name);
    let mut file = open_file_options_nofollow(&target, (false, false, true, false, true))?;
    verify_regular_file_impl(dir, &target, &file, false)?;
    tighten_open_file_0600(&target, &file)?;
    file.write_all(bytes)?;
    file.flush()
}

fn write_atomic_impl(dir: &ContainedDirectory, name: &str, bytes: &[u8]) -> io::Result<File> {
    validate_single_name(name)?;
    verify_anchor_impl(dir)?;
    let (mut temp_file, temp_path) = create_temp_file(&dir.access_path, name)?;
    if tighten_open_file_0600(&temp_path, &temp_file).is_err()
        || write_and_sync(&mut temp_file, bytes).is_err()
    {
        drop(temp_file);
        let _ = std::fs::remove_file(&temp_path);
        return Err(io::Error::other("atomic temp write failed"));
    }
    drop(temp_file);
    let destination = dir.access_path.join(name);
    rename_or_cleanup(&temp_path, &destination)?;
    open_readonly_file_impl(dir, name)
}

fn write_and_sync(file: &mut File, bytes: &[u8]) -> io::Result<()> {
    file.write_all(bytes)?;
    file.sync_all()
}

fn rename_or_cleanup(temp_path: &Path, destination: &Path) -> io::Result<()> {
    if let Err(err) = std::fs::rename(temp_path, destination) {
        let _ = std::fs::remove_file(temp_path);
        return Err(err);
    }
    Ok(())
}

fn create_temp_file(base_path: &Path, base: &str) -> io::Result<(File, PathBuf)> {
    let pid = crate::process::current_process_id();
    for _ in 0..64 {
        let seq = TEMP_NONCE.fetch_add(1, Ordering::Relaxed);
        let candidate = base_path.join(format!(".tmp-{base}-{pid}-{seq}"));
        if let Ok(file) = open_file_options_nofollow(&candidate, (false, true, false, true, false))
        {
            return Ok((file, candidate));
        }
    }
    Err(io::Error::new(
        io::ErrorKind::AlreadyExists,
        "exhausted temporary file candidates",
    ))
}

pub(super) fn validate_single_name(name: &str) -> io::Result<()> {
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

pub(super) fn invalid_input(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::InvalidInput, message)
}

pub(super) fn permission_denied(message: &'static str) -> io::Error {
    io::Error::new(io::ErrorKind::PermissionDenied, message)
}
