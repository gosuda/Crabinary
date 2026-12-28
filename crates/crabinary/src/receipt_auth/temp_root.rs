//! Trusted temporary-root selection, private directory allocation, and key entropy generation.

use std::collections::hash_map::RandomState;
use std::fs;
#[cfg(unix)]
use std::fs::File;
use std::hash::{BuildHasher as _, Hasher as _};
use std::io;
#[cfg(unix)]
use std::io::Read as _;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use platform::fs::{ContainedDirectory, directory_allows_execution, ensure_trusted_temp_parent};
use receipt::mac::KEY_LEN;

static PRIVATE_NONCE: AtomicU64 = AtomicU64::new(0);

/// Selects a verified trusted parent directory (sticky or owner-only writable, and execution-capable
/// when `require_exec` is true) for allocating private `0700` control or staging subdirectories.
pub(crate) fn select_trusted_temp_root(
    store_dir: Option<&Path>,
    target_dir: &Path,
    require_exec: bool,
) -> io::Result<PathBuf> {
    if let Ok(temp) = platform::fs::temporary_root()
        && candidate_root_acceptable(&temp, require_exec)
    {
        return Ok(temp);
    }
    if let Some(store) = store_dir {
        let _ = ContainedDirectory::open_root(store);
        if candidate_root_acceptable(store, require_exec) {
            return Ok(store.to_path_buf());
        }
    }
    if let Some(sys_root) = fallback_system_temp_root(require_exec) {
        return Ok(sys_root);
    }
    prepare_target_crabinary_root(target_dir, require_exec)
}

fn candidate_root_acceptable(path: &Path, require_exec: bool) -> bool {
    (!require_exec || directory_allows_execution(path)) && ensure_trusted_temp_parent(path).is_ok()
}

#[cfg(unix)]
fn fallback_system_temp_root(require_exec: bool) -> Option<PathBuf> {
    for candidate in [Path::new("/tmp"), Path::new("/var/tmp")] {
        if candidate_root_acceptable(candidate, require_exec) {
            return Some(candidate.to_path_buf());
        }
    }
    None
}

#[cfg(not(unix))]
fn fallback_system_temp_root(require_exec: bool) -> Option<PathBuf> {
    let _ = require_exec;
    None
}

fn prepare_target_crabinary_root(target_dir: &Path, require_exec: bool) -> io::Result<PathBuf> {
    let root = ContainedDirectory::open_root(target_dir)?;
    let _ = root.ensure_shared_child("crabinary")?;
    let crab_path = target_dir.join("crabinary");
    if candidate_root_acceptable(&crab_path, require_exec) {
        return Ok(crab_path);
    }
    Err(io::Error::new(
        io::ErrorKind::PermissionDenied,
        "no trusted execution-capable temporary directory is available",
    ))
}

/// Atomically creates an unguessable `0700` subdirectory under `root` and opens it as a [`ContainedDirectory`].
pub(crate) fn allocate_contained_private_dir(
    root: &Path,
    prefix: &str,
) -> io::Result<(PathBuf, ContainedDirectory)> {
    let mut last_err = io::Error::new(io::ErrorKind::AlreadyExists, "private directory collision");
    for attempt in 0_u64..64 {
        let name = random_private_dir_name(prefix, attempt);
        match ContainedDirectory::create_new_private_child(root, &name) {
            Ok(dir) => return Ok((root.join(name), dir)),
            Err(err) => last_err = err,
        }
    }
    Err(last_err)
}

/// Removes an empty directory at `path` without following symbolic links.
pub(crate) fn remove_empty_non_symlink_dir(path: &Path) {
    if let Ok(meta) = fs::symlink_metadata(path)
        && !meta.file_type().is_symlink()
        && meta.is_dir()
    {
        let _ = fs::remove_dir(path);
    }
}

fn random_private_dir_name(prefix: &str, attempt: u64) -> String {
    let seq = PRIVATE_NONCE.fetch_add(1, Ordering::Relaxed);
    let pid = u64::from(platform::process::current_process_id());
    let hi = hash_entropy(pid ^ seq, attempt);
    let lo = hash_entropy(seq.rotate_left(17), attempt ^ 0x9E37_79B9_7F4A_7C15);
    format!("{prefix}-{hi:016x}{lo:016x}")
}

fn hash_entropy(a: u64, b: u64) -> u64 {
    let mut hasher = RandomState::new().build_hasher();
    hasher.write_u64(a);
    hasher.write_u64(b);
    hasher.finish()
}

pub(super) fn generate_256bit_key() -> [u8; KEY_LEN] {
    let mut key = [0_u8; KEY_LEN];
    let _ = fill_os_urandom(&mut key);
    for (idx, chunk) in key.as_chunks_mut::<8>().0.iter_mut().enumerate() {
        let mixed = hash_entropy(
            u64::try_from(idx).unwrap_or(0),
            PRIVATE_NONCE.fetch_add(1, Ordering::Relaxed),
        );
        for (dst, &src) in chunk.iter_mut().zip(&mixed.to_le_bytes()) {
            *dst ^= src;
        }
    }
    key
}

#[cfg(unix)]
fn fill_os_urandom(buf: &mut [u8]) -> io::Result<()> {
    let mut file = File::open("/dev/urandom")?;
    file.read_exact(buf)
}

#[cfg(not(unix))]
fn fill_os_urandom(buf: &mut [u8]) -> io::Result<()> {
    let _ = buf;
    Ok(())
}
