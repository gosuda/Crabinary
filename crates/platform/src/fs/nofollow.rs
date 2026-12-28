//! No-follow directory handles with owner and filesystem-device containment across supported hosts.

mod portable;
mod sweep;

use std::ffi::OsStr;
use std::fs::File;
use std::io::{self, Read as _, Write as _};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use portable::{
    DirModePolicy, create_dir_with_policy, ensure_non_symlink_root, open_child_os_impl,
    open_existing_dir_impl, open_file_options_nofollow, tighten_open_file_0600, verify_anchor_impl,
    verify_regular_file_impl,
};
#[cfg(windows)]
pub(super) use portable::{current_windows_user_tag, tighten_windows_private_dir};

static TEMP_NONCE: AtomicU64 = AtomicU64::new(0);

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
        open_existing_dir_impl(path, DirModePolicy::Any, false)
    }

    /// Creates `path` if absent, strips group/world write bits if caller-owned, and opens it
    /// preserving any existing read/traverse permissions (`0755`, `0750`, `0700`).
    ///
    /// # Errors
    ///
    /// Returns an error if `path` is a symlink, belongs to another user, or permits non-owner writes.
    pub fn open_root_owner_only_writable(path: &Path) -> io::Result<Self> {
        ensure_non_symlink_root(path)?;
        open_existing_dir_impl(path, DirModePolicy::OwnerOnlyWritable, true)
    }

    /// Opens an existing non-symlink directory owned exclusively (`0700` on Unix, protected owner-only DACL on Windows) by the effective user.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` does not exist, is a symlink, belongs to another user, or permits group/world access.
    pub fn open_existing_private(path: &Path) -> io::Result<Self> {
        open_existing_dir_impl(path, DirModePolicy::Private0700, false)
    }

    /// Opens an existing non-symlink directory owned by the effective user that permits no group or world writes.
    ///
    /// # Errors
    ///
    /// Returns an error if `path` does not exist, is a symlink, belongs to another user, or permits non-owner writes.
    pub fn open_existing_owner_only_writable(path: &Path) -> io::Result<Self> {
        open_existing_dir_impl(path, DirModePolicy::OwnerOnlyWritable, false)
    }

    /// Atomically creates a brand-new `0700` direct child `name` under `parent` and opens it as a private directory.
    ///
    /// # Errors
    ///
    /// Returns `AlreadyExists` if `name` already exists, or an I/O error on invalid names, symlinks, or untrusted ownership.
    pub fn create_new_private_child(parent: &Path, name: &str) -> io::Result<Self> {
        validate_single_name(name)?;
        let candidate = parent.join(name);
        create_dir_with_policy(&candidate, false, DirModePolicy::Private0700)?;
        open_existing_dir_impl(&candidate, DirModePolicy::Private0700, false)
    }

    /// Creates direct child directory `name` (mode `0700`) if absent and opens it without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, resolves to a symlink or non-directory,
    /// belongs to another user, or crosses a filesystem boundary.
    pub fn ensure_child(&self, name: &str) -> io::Result<Self> {
        validate_single_name(name)?;
        verify_anchor_impl(self)?;
        create_dir_with_policy(
            &self.access_path.join(name),
            true,
            DirModePolicy::Private0700,
        )?;
        open_child_os_impl(
            self,
            OsStr::new(name),
            None,
            DirModePolicy::Private0700,
            true,
        )
    }

    /// Creates direct child directory `name` if absent while preserving existing read/traverse bits
    /// (stripping only group/world write bits `0o022`) and opens it without following symlinks.
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is invalid, resolves to a symlink or non-directory,
    /// belongs to another user, permits non-owner writes, or crosses a filesystem boundary.
    pub fn ensure_shared_child(&self, name: &str) -> io::Result<Self> {
        validate_single_name(name)?;
        verify_anchor_impl(self)?;
        create_dir_with_policy(
            &self.access_path.join(name),
            true,
            DirModePolicy::OwnerOnlyWritable,
        )?;
        open_child_os_impl(
            self,
            OsStr::new(name),
            None,
            DirModePolicy::OwnerOnlyWritable,
            true,
        )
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
        open_child_os_impl(self, OsStr::new(name), None, DirModePolicy::Any, false)
    }

    /// Opens an existing direct child directory `name` that must be owner-only writable (`mode & 0o022 == 0`).
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is missing, a symlink, foreign-owned, group/world-writable, or on another device.
    pub fn open_child_owner_only_writable(&self, name: &str) -> io::Result<Self> {
        validate_single_name(name)?;
        verify_anchor_impl(self)?;
        open_child_os_impl(
            self,
            OsStr::new(name),
            None,
            DirModePolicy::OwnerOnlyWritable,
            false,
        )
    }

    /// Opens an existing direct child directory `name` that must be strictly private (`0700` / protected owner-only DACL).
    ///
    /// # Errors
    ///
    /// Returns an error if `name` is missing, a symlink, foreign-owned, accessible to group/others, or on another device.
    pub fn open_private_child(&self, name: &str) -> io::Result<Self> {
        validate_single_name(name)?;
        verify_anchor_impl(self)?;
        open_child_os_impl(
            self,
            OsStr::new(name),
            None,
            DirModePolicy::Private0700,
            false,
        )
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
    tighten_open_file_0600(&file)?;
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
    tighten_open_file_0600(&file)?;
    file.write_all(bytes)?;
    file.flush()
}

fn write_atomic_impl(dir: &ContainedDirectory, name: &str, bytes: &[u8]) -> io::Result<File> {
    validate_single_name(name)?;
    verify_anchor_impl(dir)?;
    let (mut temp_file, temp_path) = create_temp_file(&dir.access_path, name)?;
    let _ = tighten_open_file_0600(&temp_file);
    if write_and_sync(&mut temp_file, bytes).is_err() {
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
