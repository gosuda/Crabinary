//! Caller-private `HMAC-SHA256` receipt and output-index authentication plus trusted temporary roots.

mod store_cache;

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
    ContainedDirectory, directory_allows_execution, effective_user_tag, ensure_trusted_temp_parent,
};
use receipt::digest::Digest;
use receipt::mac::{KEY_LEN, record_mac, verify_record_mac};

pub(crate) use store_cache::{
    PrivateInstanceCache, lookup_store_restart, record_store_miss, user_cache_subdir_name,
};

pub(crate) const UNIT_RECEIPT_DOMAIN: &str = "crabinary.unit-receipt.v1";
pub(crate) const OUTPUT_INDEX_DOMAIN: &str = "crabinary.output-index.v1";
const RECEIPT_KEY_ID_DOMAIN: &str = "crabinary.receipt-key-id.v1";

const KEY_FILE_NAME: &str = "receipt-auth-key";
const KEY_LOCK_NAME: &str = "receipt-auth-key.lock";

static PRIVATE_NONCE: AtomicU64 = AtomicU64::new(0);

/// Verification classification for an authenticated receipt or output-index record.
pub(crate) enum AuthRecordStatus {
    /// Authenticated under the active receipt key.
    Verified(Vec<u8>),
    /// Tagged with a different valid receipt key ID (from another store or `--no-store` run).
    ForeignContext,
    /// Missing, malformed, or failed MAC verification under the active receipt key.
    Invalid,
}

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

/// Active caller-private 256-bit receipt authentication key, non-secret key ID, and file path.
pub(crate) struct ReceiptAuthKey {
    key: [u8; KEY_LEN],
    key_id: String,
    key_file: PathBuf,
    _ephemeral: Option<EphemeralKeyDir>,
}

impl ReceiptAuthKey {
    /// Loads or initializes the caller-private 256-bit receipt key (`<store_dir>/receipt-auth-<user>/receipt-auth-key`
    /// in store mode without altering `<store_dir>`'s shared permissions, or an ephemeral private directory under `--no-store`).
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
    pub(crate) fn key_id(&self) -> &str {
        &self.key_id
    }

    #[must_use]
    pub(crate) fn key_file(&self) -> &Path {
        &self.key_file
    }
}

/// Derives a non-secret 64-hex identifier for `key` suitable for `-vV` fingerprinting and `.mac` headers.
#[must_use]
pub(crate) fn derive_receipt_key_id(key: &[u8; KEY_LEN]) -> String {
    record_mac(key, RECEIPT_KEY_ID_DOMAIN, "v1", b"").to_hex()
}

pub(super) fn read_existing_store_key(store_dir: &Path) -> Option<[u8; KEY_LEN]> {
    let subdir_name = format!("receipt-auth-{}", effective_user_tag());
    let key_dir = ContainedDirectory::open_existing_private(&store_dir.join(subdir_name)).ok()?;
    let bytes = key_dir.read_private_file(KEY_FILE_NAME).ok()?;
    <[u8; KEY_LEN]>::try_from(bytes.as_slice()).ok()
}

pub(super) fn prepare_persistent_store_key(store_dir: &Path) -> io::Result<ReceiptAuthKey> {
    let store = ContainedDirectory::open_root(store_dir)?;
    let subdir_name = format!("receipt-auth-{}", effective_user_tag());
    let key_dir = store.ensure_child(&subdir_name)?;
    let key_file = store_dir.join(&subdir_name).join(KEY_FILE_NAME);
    let lock = key_dir.open_private_file(KEY_LOCK_NAME)?;
    lock.lock()?;
    if let Ok(existing) = key_dir.read_private_file(KEY_FILE_NAME)
        && let Ok(key) = <[u8; KEY_LEN]>::try_from(existing.as_slice())
    {
        return Ok(ReceiptAuthKey {
            key_id: derive_receipt_key_id(&key),
            key,
            key_file,
            _ephemeral: None,
        });
    }
    let key = generate_256bit_key();
    let _ = key_dir.write_atomic_file(KEY_FILE_NAME, &key)?;
    drop(lock);
    Ok(ReceiptAuthKey {
        key_id: derive_receipt_key_id(&key),
        key,
        key_file,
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
        key_id: derive_receipt_key_id(&key),
        key,
        key_file,
        _ephemeral: Some(EphemeralKeyDir {
            dir_path,
            dir_handle,
        }),
    })
}

/// Ensures `<target_dir>/crabinary/receipts` is owner-only writable and `{outputs,auth/units,auth/outputs}` are `0700`.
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

/// Opens `<receipts_dir>` as an owner-writable [`ContainedDirectory`] for compiler-role persistence.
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
        return crab.ensure_owner_writable_child("receipts");
    }
    ContainedDirectory::open_root(receipts_dir)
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

/// Writes `<record_id>.mac` (`<key_id>:<tag_hex>`) atomically inside `tag_dir`.
pub(crate) fn write_record_tag(
    tag_dir: &ContainedDirectory,
    record_id: &str,
    domain: &str,
    payload: &[u8],
    key: &[u8; KEY_LEN],
) -> io::Result<()> {
    let key_id = derive_receipt_key_id(key);
    let tag = record_mac(key, domain, record_id, payload).to_hex();
    let mac_name = format!("{record_id}.mac");
    let formatted = format!("{key_id}:{tag}");
    let _ = tag_dir.write_atomic_file(&mac_name, formatted.as_bytes())?;
    Ok(())
}

/// Reads `record_id` from `data_dir` and classifies `<record_id>.mac` in `tag_dir` against `key`.
pub(crate) fn read_authenticated_record_status(
    data_dir: &ContainedDirectory,
    tag_dir: &ContainedDirectory,
    record_id: &str,
    domain: &str,
    key: &[u8; KEY_LEN],
) -> AuthRecordStatus {
    let (Ok(payload), Ok(mac_bytes)) = (
        data_dir.read_private_file(record_id),
        tag_dir.read_private_file(&format!("{record_id}.mac")),
    ) else {
        return AuthRecordStatus::Invalid;
    };
    let Ok(raw_str) = std::str::from_utf8(&mac_bytes) else {
        return AuthRecordStatus::Invalid;
    };
    classify_mac_tag(raw_str.trim(), key, domain, record_id, payload)
}

fn classify_mac_tag(
    trimmed: &str,
    key: &[u8; KEY_LEN],
    domain: &str,
    record_id: &str,
    payload: Vec<u8>,
) -> AuthRecordStatus {
    let active_id = derive_receipt_key_id(key);
    let tag_hex = match trimmed.split_once(':') {
        Some((recorded_id, rest_hex)) => {
            if Digest::from_hex(recorded_id).is_err() {
                return AuthRecordStatus::Invalid;
            }
            if recorded_id != active_id {
                return AuthRecordStatus::ForeignContext;
            }
            rest_hex
        }
        None => trimmed,
    };
    let Ok(expected) = Digest::from_hex(tag_hex) else {
        return AuthRecordStatus::Invalid;
    };
    if verify_record_mac(key, domain, record_id, &payload, expected) {
        AuthRecordStatus::Verified(payload)
    } else {
        AuthRecordStatus::Invalid
    }
}

/// Selects a verified trusted parent directory for allocating private `0700` control or staging subdirectories.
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
