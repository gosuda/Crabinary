//! Caller-private `HMAC-SHA256` receipt and output-index authentication plus trusted temporary roots.

mod temp_root;

use std::io;
use std::path::{Path, PathBuf};

use platform::fs::ContainedDirectory;
use receipt::digest::Digest;
use receipt::mac::{KEY_LEN, record_mac, verify_record_mac};

use temp_root::generate_256bit_key;
pub(crate) use temp_root::{
    allocate_contained_private_dir, remove_empty_non_symlink_dir, select_trusted_temp_root,
};

pub(crate) const UNIT_RECEIPT_DOMAIN: &str = "crabinary.unit-receipt.v1";
pub(crate) const OUTPUT_INDEX_DOMAIN: &str = "crabinary.output-index.v1";
const KEY_ID_DOMAIN: &str = "crabinary.receipt-key-id.v1";

const KEY_FILE_NAME: &str = "receipt-auth-key";
const KEY_LOCK_NAME: &str = "receipt-auth-key.lock";
pub(crate) const KEY_ID_HEX_LEN: usize = 32;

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

/// Active caller-private 256-bit receipt authentication key, derived 128-bit key ID, and file path.
pub(crate) struct ReceiptAuthKey {
    key: [u8; KEY_LEN],
    key_id: String,
    key_file: PathBuf,
    _ephemeral: Option<EphemeralKeyDir>,
}

/// Open `0700` per-key authentication context and MAC tag directories for persisting unit records.
pub(crate) struct AuthWritePartition {
    key_id: String,
    ctx_units: ContainedDirectory,
    ctx_outputs: ContainedDirectory,
    tag_units: ContainedDirectory,
    tag_outputs: ContainedDirectory,
}

impl ReceiptAuthKey {
    /// Loads or initializes the caller-private 256-bit receipt key (`<store_dir>/receipt-auth-<user>/receipt-auth-key`
    /// in store mode, or an ephemeral private directory under `--no-store` so the store stays untouched).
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

impl AuthWritePartition {
    pub(crate) fn open(
        receipts: &ContainedDirectory,
        key: &[u8; KEY_LEN],
    ) -> io::Result<AuthWritePartition> {
        let key_id = receipt_key_id(key);
        let auth = receipts.ensure_child("auth")?;
        let tag_units = auth.ensure_child("units")?;
        let tag_outputs = auth.ensure_child("outputs")?;
        let ctx = auth.ensure_child("context")?.ensure_child(&key_id)?;
        let ctx_units = ctx.ensure_child("units")?;
        let ctx_outputs = ctx.ensure_child("outputs")?;
        Ok(AuthWritePartition {
            key_id,
            ctx_units,
            ctx_outputs,
            tag_units,
            tag_outputs,
        })
    }

    pub(crate) fn write_unit(
        &self,
        record_id: &str,
        payload: &[u8],
        key: &[u8; KEY_LEN],
    ) -> io::Result<()> {
        let _ = self.ctx_units.write_atomic_file(record_id, payload)?;
        write_tagged_mac(
            &self.tag_units,
            &self.key_id,
            record_id,
            UNIT_RECEIPT_DOMAIN,
            payload,
            key,
        )
    }

    pub(crate) fn write_output(
        &self,
        record_id: &str,
        payload: &[u8],
        key: &[u8; KEY_LEN],
    ) -> io::Result<()> {
        let _ = self.ctx_outputs.write_atomic_file(record_id, payload)?;
        write_tagged_mac(
            &self.tag_outputs,
            &self.key_id,
            record_id,
            OUTPUT_INDEX_DOMAIN,
            payload,
            key,
        )
    }
}

/// Derives a deterministic, non-secret 128-bit lowercase hex identifier for `key`.
#[must_use]
pub(crate) fn receipt_key_id(key: &[u8; KEY_LEN]) -> String {
    let hex = record_mac(key, KEY_ID_DOMAIN, "key-id", b"").to_hex();
    hex[..KEY_ID_HEX_LEN].to_owned()
}

/// Formats `<key_id>_<record_id>.mac` inside `receipts/auth/{units,outputs}/`.
#[must_use]
pub(crate) fn tagged_mac_name(key_id: &str, record_id: &str) -> String {
    format!("{key_id}_{record_id}.mac")
}

/// Reports whether `tag_names` contains at least one `<32_hex>_<record_id>.mac` tag.
#[must_use]
pub(crate) fn record_has_any_key_tag(tag_names: &[String], record_id: &str) -> bool {
    let suffix = format!("_{record_id}.mac");
    tag_names.iter().any(|name| {
        name.strip_suffix(&suffix).is_some_and(|prefix| {
            prefix.len() == KEY_ID_HEX_LEN
                && prefix
                    .bytes()
                    .all(|b| b.is_ascii_digit() || matches!(b, b'a'..=b'f'))
        })
    })
}

fn prepare_persistent_store_key(store_dir: &Path) -> io::Result<ReceiptAuthKey> {
    let store = ContainedDirectory::open_root(store_dir)?;
    let subdir_name = format!("receipt-auth-{}", platform::fs::effective_user_tag());
    let key_dir = store.ensure_child(&subdir_name)?;
    let key_dir_path = store_dir.join(&subdir_name);
    let lock = key_dir.open_private_file(KEY_LOCK_NAME)?;
    lock.lock()?;
    if let Ok(existing) = key_dir.read_private_file(KEY_FILE_NAME)
        && let Ok(key) = <[u8; KEY_LEN]>::try_from(existing.as_slice())
    {
        return Ok(ReceiptAuthKey {
            key_id: receipt_key_id(&key),
            key,
            key_file: key_dir_path.join(KEY_FILE_NAME),
            _ephemeral: None,
        });
    }
    let key = generate_256bit_key();
    let _ = key_dir.write_atomic_file(KEY_FILE_NAME, &key)?;
    drop(lock);
    Ok(ReceiptAuthKey {
        key_id: receipt_key_id(&key),
        key,
        key_file: key_dir_path.join(KEY_FILE_NAME),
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
        key_id: receipt_key_id(&key),
        key,
        key_file,
        _ephemeral: Some(EphemeralKeyDir {
            dir_path,
            dir_handle,
        }),
    })
}

/// Ensures `<target_dir>/crabinary/receipts` and `outputs` preserve read/traverse modes while keeping
/// `auth/` and `auth/context/<key_id>/{units,outputs}` strictly `0700` owner-private.
pub(crate) fn ensure_private_receipts_tree(
    target_dir: &Path,
    receipts_dir: &Path,
    active_key_id: Option<&str>,
) -> io::Result<ContainedDirectory> {
    let receipts = open_contained_receipts_with_target(Some(target_dir), receipts_dir)?;
    let _ = receipts.ensure_shared_child("outputs")?;
    ensure_auth_subdirs(&receipts, active_key_id)?;
    Ok(receipts)
}

fn ensure_auth_subdirs(
    receipts: &ContainedDirectory,
    active_key_id: Option<&str>,
) -> io::Result<()> {
    let auth = receipts.ensure_child("auth")?;
    let _ = auth.ensure_child("units")?;
    let _ = auth.ensure_child("outputs")?;
    let ctx_root = auth.ensure_child("context")?;
    if let Some(key_id) = active_key_id {
        let ctx = ctx_root.ensure_child(key_id)?;
        let _ = ctx.ensure_child("units")?;
        let _ = ctx.ensure_child("outputs")?;
    }
    Ok(())
}

/// Opens `<receipts_dir>` as an owner-only-writable [`ContainedDirectory`] for compiler-role persistence.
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
        return crab.ensure_shared_child("receipts");
    }
    ContainedDirectory::open_root_owner_only_writable(receipts_dir)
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

fn write_tagged_mac(
    tag_dir: &ContainedDirectory,
    key_id: &str,
    record_id: &str,
    domain: &str,
    payload: &[u8],
    key: &[u8; KEY_LEN],
) -> io::Result<()> {
    let tag = record_mac(key, domain, record_id, payload);
    let mac_name = tagged_mac_name(key_id, record_id);
    let _ = tag_dir.write_atomic_file(&mac_name, tag.to_hex().as_bytes())?;
    Ok(())
}

/// Reads `record_id` from `ctx_dir` and verifies `<key_id>_<record_id>.mac` in `tag_dir` under `key`.
pub(crate) fn read_authenticated_partition_record(
    ctx_dir: &ContainedDirectory,
    tag_dir: &ContainedDirectory,
    key_id: &str,
    record_id: &str,
    domain: &str,
    key: &[u8; KEY_LEN],
) -> Option<Vec<u8>> {
    let payload = ctx_dir.read_private_file(record_id).ok()?;
    let mac_bytes = tag_dir
        .read_private_file(&tagged_mac_name(key_id, record_id))
        .ok()?;
    let mac_str = std::str::from_utf8(&mac_bytes).ok()?.trim();
    let expected = Digest::from_hex(mac_str).ok()?;
    verify_record_mac(key, domain, record_id, &payload, expected).then_some(payload)
}
