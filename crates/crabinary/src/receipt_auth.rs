//! Caller-private `HMAC-SHA256` receipt and output-index authentication plus trusted temporary roots.

mod tags;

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

use platform::fs::{
    ContainedDirectory, caller_scope_tag, directory_allows_execution, ensure_trusted_temp_parent,
};
use receipt::mac::KEY_LEN;

pub(crate) use self::tags::{
    RecordAuth, auth_context_id, read_authenticated_record, verify_record_in_context,
    write_record_tag,
};

pub(crate) const UNIT_RECEIPT_DOMAIN: &str = "crabinary.unit-receipt.v1";
pub(crate) const OUTPUT_INDEX_DOMAIN: &str = "crabinary.output-index.v1";

const KEY_FILE_NAME: &str = "receipt-auth-key";
const KEY_LOCK_NAME: &str = "receipt-auth-key.lock";

static PRIVATE_NONCE: AtomicU64 = AtomicU64::new(0);

struct EphemeralKeyDir {
    dir_path: PathBuf,
    dir_handle: ContainedDirectory,
}

impl Drop for EphemeralKeyDir {
    fn drop(&mut self) {
        self.dir_handle.remove_children_except(None);
        remove_empty_non_symlink_dir(&self.dir_path);
    }
}

/// Active caller-private 256-bit receipt authentication key, non-secret context ID, and file path.
pub(crate) struct ReceiptAuthKey {
    key: [u8; KEY_LEN],
    context_id: String,
    key_file: PathBuf,
    _ephemeral: Option<EphemeralKeyDir>,
}

impl ReceiptAuthKey {
    /// Loads or initializes the caller-private 256-bit receipt key (`<store_dir>/receipt-auth-<caller>/receipt-auth-key`
    /// in store mode without altering `<store_dir>` permissions, or an ephemeral private directory under `--no-store`).
    pub(crate) fn prepare(
        store_dir: Option<&Path>,
        target_dir: &Path,
        no_store: bool,
    ) -> io::Result<Self> {
        if no_store {
            return prepare_ephemeral_key(target_dir);
        }
        let dir = store_dir
            .ok_or_else(|| io::Error::new(io::ErrorKind::NotFound, "missing store directory"))?;
        prepare_persistent_store_key(dir)
    }

    #[must_use]
    pub(crate) const fn key(&self) -> &[u8; KEY_LEN] {
        &self.key
    }

    #[must_use]
    pub(crate) fn context_id(&self) -> &str {
        &self.context_id
    }

    #[must_use]
    pub(crate) fn key_file(&self) -> &Path {
        &self.key_file
    }
}

fn caller_auth_subdir_name() -> String {
    format!("receipt-auth-{}", caller_scope_tag())
}

fn prepare_persistent_store_key(store_dir: &Path) -> io::Result<ReceiptAuthKey> {
    let store = ContainedDirectory::open_root(store_dir)?;
    let subdir_name = caller_auth_subdir_name();
    let auth_dir = store.ensure_child(&subdir_name)?;
    let key_file_path = store_dir.join(&subdir_name).join(KEY_FILE_NAME);
    let lock = auth_dir.open_private_file(KEY_LOCK_NAME)?;
    lock.lock()?;
    if let Ok(existing) = auth_dir.read_private_file(KEY_FILE_NAME)
        && let Ok(key) = <[u8; KEY_LEN]>::try_from(existing.as_slice())
    {
        return Ok(ReceiptAuthKey {
            context_id: auth_context_id(&key),
            key,
            key_file: key_file_path,
            _ephemeral: None,
        });
    }
    let key = generate_256bit_key();
    let _ = auth_dir.write_atomic_file(KEY_FILE_NAME, &key)?;
    drop(lock);
    Ok(ReceiptAuthKey {
        context_id: auth_context_id(&key),
        key,
        key_file: key_file_path,
        _ephemeral: None,
    })
}

fn prepare_ephemeral_key(target_dir: &Path) -> io::Result<ReceiptAuthKey> {
    let root = select_trusted_temp_root(None, target_dir, false)?;
    let (dir_path, dir_handle) = allocate_contained_private_dir(&root, "crab-rkey")?;
    let key = generate_256bit_key();
    let _ = dir_handle.write_atomic_file(KEY_FILE_NAME, &key)?;
    let key_file = dir_path.join(KEY_FILE_NAME);
    Ok(ReceiptAuthKey {
        context_id: auth_context_id(&key),
        key,
        key_file,
        _ephemeral: Some(EphemeralKeyDir {
            dir_path,
            dir_handle,
        }),
    })
}

/// Ensures `<target_dir>/crabinary/receipts/{outputs,auth/units,auth/outputs}` exist as `0700` owner-only directories
/// without altering existing permissions on `<target_dir>/crabinary`.
pub(crate) fn ensure_private_receipts_tree(
    target_dir: &Path,
    receipts_dir: &Path,
) -> io::Result<ContainedDirectory> {
    let receipts = open_contained_receipts_with_target(Some(target_dir), receipts_dir)?;
    let _ = receipts.ensure_child("outputs")?;
    let auth = receipts.ensure_child("auth")?;
    let _ = auth.ensure_child("units")?;
    let _ = auth.ensure_child("outputs")?;
    Ok(receipts)
}

/// Opens `<receipts_dir>` as a private `0700` [`ContainedDirectory`] for compiler-role persistence.
pub(crate) fn open_contained_receipts_dir(receipts_dir: &Path) -> io::Result<ContainedDirectory> {
    let target_dir = receipts_dir.parent().and_then(Path::parent);
    open_contained_receipts_with_target(target_dir, receipts_dir)
}

fn open_contained_receipts_with_target(
    target_dir: Option<&Path>,
    receipts_dir: &Path,
) -> io::Result<ContainedDirectory> {
    if let Some(target) = target_dir
        && receipts_dir == target.join("crabinary").join("receipts")
    {
        let root = ContainedDirectory::open_root(target)?;
        let crab = root.ensure_shared_child("crabinary")?;
        return crab.ensure_child("receipts");
    }
    if let (Some(parent), Some(name)) = (
        receipts_dir.parent().filter(|p| !p.as_os_str().is_empty()),
        receipts_dir.file_name().and_then(|n| n.to_str()),
    ) {
        let parent_dir = ContainedDirectory::open_root(parent)?;
        return parent_dir.ensure_child(name);
    }
    ContainedDirectory::open_existing_private(receipts_dir)
}

/// Loads the 256-bit receipt authentication key in the compiler role when `CRABINARY_RECEIPT_KEY_FILE` is set.
pub(crate) fn load_role_key() -> Result<Option<[u8; KEY_LEN]>, ()> {
    let Some(raw_path) = std::env::var_os("CRABINARY_RECEIPT_KEY_FILE").filter(|v| !v.is_empty())
    else {
        return Ok(None);
    };
    let key_path = PathBuf::from(raw_path);
    let parent = key_path.parent().ok_or(())?;
    let name = key_path.file_name().and_then(|n| n.to_str()).ok_or(())?;
    let dir = ContainedDirectory::open_existing_private(parent).map_err(|_| ())?;
    let bytes = dir.read_private_file(name).map_err(|_| ())?;
    let key = <[u8; KEY_LEN]>::try_from(bytes.as_slice()).map_err(|_| ())?;
    Ok(Some(key))
}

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
    if let Some(store) = store_dir
        && let Some(chosen) = select_store_temp_root(store, require_exec)
    {
        return Ok(chosen);
    }
    if let Some(sys_root) = fallback_system_temp_root(require_exec) {
        return Ok(sys_root);
    }
    prepare_target_crabinary_root(target_dir, require_exec)
}

fn select_store_temp_root(store: &Path, require_exec: bool) -> Option<PathBuf> {
    let store_root = ContainedDirectory::open_root(store).ok()?;
    if candidate_root_acceptable(store, require_exec) {
        return Some(store.to_path_buf());
    }
    let subdir_name = caller_auth_subdir_name();
    let _ = store_root.ensure_child(&subdir_name).ok()?;
    let private_sub = store.join(subdir_name);
    candidate_root_acceptable(&private_sub, require_exec).then_some(private_sub)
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
    let crab = root.ensure_shared_child("crabinary")?;
    let _ = crab.ensure_child("tmp")?;
    let tmp_path = target_dir.join("crabinary").join("tmp");
    if candidate_root_acceptable(&tmp_path, require_exec) {
        return Ok(tmp_path);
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

fn generate_256bit_key() -> [u8; KEY_LEN] {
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
