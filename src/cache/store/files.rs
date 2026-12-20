use std::fs::{self, DirBuilder, File};
use std::io::{self, Read, Write};
use std::ops::Deref;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use rustix::fs::{Access, AtFlags, CWD, FlockOperation, Mode, OFlags, accessat};
use rustix::io::Errno;

use super::{CrabinaryError, MaterializeMethod, RejectionReason, SnapshotHash};

pub(super) static UNIQUE_SEQ: AtomicU64 = AtomicU64::new(1);
pub(super) const BLOB_MODE: u32 = 0o444;
pub(super) const EXEC_MODE: u32 = 0o755;
const DIR_MODE: u32 = 0o700;
const LOCK_MODE: u32 = 0o600;

fn parent(path: &Path) -> &Path {
    path.parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."))
}

pub(super) fn sync_parent(path: &Path) -> Result<(), CrabinaryError> {
    let dir = parent(path);
    File::open(dir)
        .and_then(|f| f.sync_all())
        .map_err(|err| CrabinaryError::io_path("sync parent directory", dir, err))
}

fn owned_mode(meta: &fs::Metadata, mode: u32) -> bool {
    meta.uid() == rustix::process::geteuid().as_raw() && meta.mode() & 0o7777 == mode
}

pub(super) fn check_private_dir(path: &Path) -> Result<(), CrabinaryError> {
    let meta = fs::symlink_metadata(path)
        .map_err(|err| CrabinaryError::io_path("stat private cache directory", path, err))?;
    if !meta.is_dir() || !owned_mode(&meta, DIR_MODE) {
        return Err(CrabinaryError::io_path(
            "expected owner-only 0700 cache directory",
            path,
            io::ErrorKind::PermissionDenied.into(),
        ));
    }
    Ok(())
}

pub(super) fn ensure_private_dir(path: &Path) -> Result<(), CrabinaryError> {
    match check_private_dir(path) {
        Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {}
        other => return other,
    }
    let dir = parent(path);
    if !dir
        .try_exists()
        .map_err(|err| CrabinaryError::io_path("stat cache parent", dir, err))?
    {
        ensure_private_dir(dir)?;
    }
    match DirBuilder::new().mode(DIR_MODE).create(path) {
        Ok(()) => sync_parent(path)?,
        Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
        Err(err) => {
            return Err(CrabinaryError::io_path(
                "create private cache directory",
                path,
                err,
            ));
        }
    }
    check_private_dir(path)
}

pub(super) fn unique_dir(parent: &Path, key: SnapshotHash) -> Result<PathBuf, CrabinaryError> {
    ensure_private_dir(parent)?;
    loop {
        let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
        let path = parent.join(format!("{key}-{}-{seq}", std::process::id()));
        match DirBuilder::new().mode(DIR_MODE).create(&path) {
            Ok(()) => {
                check_private_dir(&path)?;
                return Ok(path);
            }
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {}
            Err(err) => {
                return Err(CrabinaryError::io_path(
                    "create unique cache directory",
                    path,
                    err,
                ));
            }
        }
    }
}

pub(super) fn valid_lock(meta: &fs::Metadata) -> bool {
    meta.is_file() && owned_mode(meta, LOCK_MODE) && meta.nlink() == 1
}

#[derive(Debug)]
#[must_use]
pub(super) struct StoreLock(File);

impl Drop for StoreLock {
    fn drop(&mut self) {
        let _ = rustix::fs::flock(&self.0, FlockOperation::Unlock);
    }
}

impl Deref for StoreLock {
    type Target = File;

    fn deref(&self) -> &Self::Target {
        &self.0
    }
}

impl AsFd for StoreLock {
    fn as_fd(&self) -> BorrowedFd<'_> {
        self.0.as_fd()
    }
}

pub(super) fn open_lock_file(path: &Path) -> Result<StoreLock, CrabinaryError> {
    ensure_private_dir(parent(path))?;
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(LOCK_MODE)
        .custom_flags((OFlags::NOFOLLOW | OFlags::NONBLOCK).bits().cast_signed())
        .open(path)
        .map_err(|err| CrabinaryError::io_path("open store lock", path, err))?;
    let meta = file
        .metadata()
        .map_err(|err| CrabinaryError::io_path("stat store lock", path, err))?;
    if !valid_lock(&meta) {
        return Err(CrabinaryError::io_path(
            "invalid store lock",
            path,
            io::ErrorKind::PermissionDenied.into(),
        ));
    }
    Ok(StoreLock(file))
}

pub(super) fn lock(path: &Path, operation: FlockOperation) -> Result<StoreLock, CrabinaryError> {
    let file = open_lock_file(path)?;
    rustix::fs::flock(&file, operation)
        .map_err(|err| CrabinaryError::io_path("lock generation store", path, err.into()))?;
    Ok(file)
}

pub(super) fn finish_file(file: &File, path: &Path, mode: u32) -> Result<(), CrabinaryError> {
    file.set_permissions(fs::Permissions::from_mode(mode))
        .and_then(|()| file.sync_all())
        .map_err(|err| CrabinaryError::io_path("set mode and sync cache file", path, err))
}

pub(super) fn write_synced_readonly_file(path: &Path, bytes: &[u8]) -> Result<(), CrabinaryError> {
    let mut file = File::create_new(path)
        .map_err(|err| CrabinaryError::io_path("create staged file", path, err))?;
    file.write_all(bytes)
        .map_err(|err| CrabinaryError::io_path("write staged file", path, err))?;
    finish_file(&file, path, BLOB_MODE)
}

fn corrupt(digest: SnapshotHash, path: &Path) -> CrabinaryError {
    CrabinaryError::CacheCorrupt {
        digest: digest.to_string(),
        detail: format!("invalid immutable file at {}", path.display()),
    }
}

pub(super) fn open_immutable(path: &Path, digest: SnapshotHash) -> Result<File, CrabinaryError> {
    let fd = rustix::fs::open(
        path,
        OFlags::RDONLY | OFlags::NOFOLLOW | OFlags::NONBLOCK | OFlags::CLOEXEC,
        Mode::empty(),
    )
    .map_err(|err| match err {
        Errno::LOOP => corrupt(digest, path),
        other => CrabinaryError::io_path("open immutable file", path, other.into()),
    })?;
    let file = File::from(fd);
    let meta = file
        .metadata()
        .map_err(|err| CrabinaryError::io_path("stat immutable file", path, err))?;
    if !meta.is_file() || !owned_mode(&meta, BLOB_MODE) {
        return Err(corrupt(digest, path));
    }
    Ok(file)
}

pub(super) fn verify_blob(
    path: &Path,
    digest: SnapshotHash,
    len: u64,
) -> Result<File, CrabinaryError> {
    let mut file = open_immutable(path, digest)?;
    let mut hasher = blake3::Hasher::new();
    let bytes = io::copy(&mut file, &mut hasher)
        .map_err(|err| CrabinaryError::io_path("hash immutable file", path, err))?;
    if bytes != len || hasher.finalize().as_bytes() != digest.as_bytes() {
        return Err(corrupt(digest, path));
    }
    Ok(file)
}

pub(super) fn read_blob(
    path: &Path,
    digest: SnapshotHash,
    len: u64,
) -> Result<Vec<u8>, CrabinaryError> {
    let mut file = open_immutable(path, digest)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)
        .map_err(|err| CrabinaryError::io_path("read optional cache value", path, err))?;
    if bytes.len() as u64 != len || SnapshotHash::hash_bytes(&bytes) != digest {
        return Err(corrupt(digest, path));
    }
    Ok(bytes)
}

pub(super) fn rejection(error: &CrabinaryError) -> RejectionReason {
    match error {
        CrabinaryError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound => {
            RejectionReason::MissingMandatoryFile
        }
        _ => RejectionReason::CorruptDigest,
    }
}

pub(crate) fn temp_sibling_path(dst: &Path) -> PathBuf {
    let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
    parent(dst).join(format!(".crabinary-{}-{seq}.tmp", std::process::id()))
}

pub(super) fn runnable(path: &Path) -> io::Result<bool> {
    let file = File::from(rustix::fs::open(
        path,
        OFlags::PATH | OFlags::NOFOLLOW | OFlags::CLOEXEC,
        Mode::empty(),
    )?);
    let held = file.metadata()?;
    if !held.is_file() {
        return Ok(false);
    }
    let mut descriptor = [0; 32];
    let mut tail = descriptor.as_mut_slice();
    write!(tail, "/proc/self/fd/{}", file.as_raw_fd())?;
    let unused = tail.len();
    let name = &descriptor[..descriptor.len() - unused];
    match accessat(CWD, name, Access::EXEC_OK, AtFlags::EACCESS) {
        Ok(()) => {}
        Err(Errno::ACCESS) => return Ok(false),
        Err(err) => return Err(err.into()),
    }
    let named = fs::symlink_metadata(path)?;
    Ok(named.dev() == held.dev() && named.ino() == held.ino())
}

pub(super) fn materialize(
    src: &Path,
    dst: &Path,
    blob: Option<(SnapshotHash, u64)>,
) -> Result<MaterializeMethod, CrabinaryError> {
    fs::create_dir_all(parent(dst))
        .map_err(|err| CrabinaryError::io_path("create output directory", dst, err))?;
    let tmp = temp_sibling_path(dst);
    if let Some((digest, len)) = blob {
        match fs::hard_link(src, &tmp) {
            Ok(()) => {
                let _cleanup = std::mem::DropGuard::new(&tmp, |path| {
                    let _ = fs::remove_file(path);
                });
                verify_blob(&tmp, digest, len)?;
                replace(&tmp, dst)?;
                return Ok(MaterializeMethod::HardLink);
            }
            Err(err)
                if matches!(
                    err.raw_os_error().map(Errno::from_raw_os_error),
                    Some(Errno::XDEV | Errno::MLINK)
                ) => {}
            Err(err) => {
                return Err(CrabinaryError::io_path(
                    "hard link immutable artifact",
                    dst,
                    err,
                ));
            }
        }
    }
    let mut reader = if let Some((digest, _)) = blob {
        open_immutable(src, digest)?
    } else {
        File::open(src).map_err(|err| CrabinaryError::io_path("open executable", src, err))?
    };
    let mut writer = File::create_new(&tmp)
        .map_err(|err| CrabinaryError::io_path("create temporary output", &tmp, err))?;
    let _cleanup = std::mem::DropGuard::new(&tmp, |path| {
        let _ = fs::remove_file(path);
    });
    let method = if blob.is_some() && rustix::fs::ioctl_ficlone(&writer, &reader).is_ok() {
        MaterializeMethod::Reflink
    } else {
        io::copy(&mut reader, &mut writer)
            .map_err(|err| CrabinaryError::io_path("copy output", &tmp, err))?;
        MaterializeMethod::Copy
    };
    if let Some((digest, len)) = blob {
        finish_file(&writer, &tmp, BLOB_MODE)?;
        verify_blob(&tmp, digest, len)?;
    } else {
        finish_file(&writer, &tmp, EXEC_MODE)?;
    }
    drop(writer);
    replace(&tmp, dst)?;
    Ok(method)
}

pub(crate) fn replace(src: &Path, dst: &Path) -> Result<(), CrabinaryError> {
    fs::rename(src, dst).map_err(|err| CrabinaryError::io_path("replace output", dst, err))?;
    sync_parent(dst)
}
