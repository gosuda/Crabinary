//! Caller-private `0700` store cache partitioning and `HMAC-SHA256` instance record authentication.

use std::fs;
use std::path::{Path, PathBuf};

use platform::fs::{ContainedDirectory, effective_user_tag, is_owner_only_writable};
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::keys::UnitKey;
use receipt::mac::{KEY_LEN, record_mac, verify_record_mac};
use store::{CapabilityMiss, PathCodec, RecordKey, RecordKind, Store};

const INSTANCE_CACHE_DOMAIN: &str = "crabinary.instance-record.v1";
const AUTH_MAGIC: &[u8; 5] = b"S1MAC";
const INSTANCE_TAG: u8 = b'I';
const HEADER_LEN: usize = 5 + 1 + 8;

/// Single-component caller-private cache directory name under `<store_dir>`.
#[must_use]
pub(crate) fn user_cache_subdir_name() -> String {
    format!("cache-{}", effective_user_tag())
}

/// Open caller-private `0700` instance cache directory and `HMAC-SHA256` authentication key.
pub(crate) struct PrivateInstanceCache {
    store_dir: PathBuf,
    subdir_name: String,
    user_cache: ContainedDirectory,
    instance_dir: ContainedDirectory,
    key: [u8; KEY_LEN],
}

impl PrivateInstanceCache {
    /// Opens an existing caller-private instance cache read-only without creating directories or key files.
    #[must_use]
    pub(crate) fn open_existing_for_read(store_dir: &Path) -> Option<Self> {
        let key = resolve_read_key(store_dir)?;
        let subdir_name = user_cache_subdir_name();
        let user_cache =
            ContainedDirectory::open_existing_private(&store_dir.join(&subdir_name)).ok()?;
        let instance_dir = user_cache.open_private_child("instance").ok()?;
        Some(Self {
            store_dir: store_dir.to_path_buf(),
            subdir_name,
            user_cache,
            instance_dir,
            key,
        })
    }

    /// Opens or initializes the caller-private `0700` instance cache and store authentication key.
    pub(crate) fn open_for_publish(store_dir: &Path) -> Result<Self, PathBuf> {
        let key = resolve_publish_key(store_dir)?;
        let store =
            ContainedDirectory::open_root(store_dir).map_err(|_| store_dir.to_path_buf())?;
        let subdir_name = user_cache_subdir_name();
        let cache_path = store_dir.join(&subdir_name);
        let user_cache = store
            .ensure_child(&subdir_name)
            .map_err(|_| cache_path.clone())?;
        let instance_dir = user_cache
            .ensure_child("instance")
            .map_err(|_| cache_path.join("instance"))?;
        Ok(Self {
            store_dir: store_dir.to_path_buf(),
            subdir_name,
            user_cache,
            instance_dir,
            key,
        })
    }

    /// Reads and authenticates the cached object payload for `digest`, returning `None` if absent or untrusted.
    #[must_use]
    pub(crate) fn read_instance(&self, digest: Digest) -> Option<Vec<u8>> {
        let hex = digest.to_hex();
        let bytes = self.instance_dir.read_private_file(&hex).ok()?;
        decode_authenticated_instance(&bytes, &hex, &self.key)
    }

    /// Atomically publishes an `HMAC-SHA256`-authenticated `0600` instance record for `digest`.
    pub(crate) fn publish_instance(&self, digest: Digest, payload: &[u8]) -> Result<(), PathBuf> {
        let hex = digest.to_hex();
        let cache_path = self.store_dir.join(&self.subdir_name);
        let dest_path = cache_path.join("instance").join(&hex);
        let locks_dir = self
            .user_cache
            .ensure_child("locks")
            .map_err(|_| cache_path.join("locks"))?;
        let lock_name = format!("instance-{hex}.lock");
        let lock_file = locks_dir
            .open_private_file(&lock_name)
            .map_err(|_| cache_path.join("locks").join(&lock_name))?;
        lock_file.lock().map_err(|_| dest_path.clone())?;
        if self
            .read_instance(digest)
            .is_some_and(|existing| existing == payload)
        {
            return Ok(());
        }
        let framed = encode_authenticated_instance(&hex, payload, &self.key);
        let _ = self
            .instance_dir
            .write_atomic_file(&hex, &framed)
            .map_err(|_| dest_path)?;
        Ok(())
    }
}

fn resolve_read_key(store_dir: &Path) -> Option<[u8; KEY_LEN]> {
    match super::load_role_key() {
        Ok(Some(key)) => Some(key),
        Ok(None) => super::read_existing_store_key(store_dir),
        Err(()) => None,
    }
}

fn resolve_publish_key(store_dir: &Path) -> Result<[u8; KEY_LEN], PathBuf> {
    match super::load_role_key() {
        Ok(Some(key)) => Ok(key),
        Ok(None) => super::prepare_persistent_store_key(store_dir)
            .map(|auth| auth.key)
            .map_err(|_| store_dir.to_path_buf()),
        Err(()) => Err(store_dir.to_path_buf()),
    }
}

fn encode_authenticated_instance(hex_key: &str, payload: &[u8], key: &[u8; KEY_LEN]) -> Vec<u8> {
    let mut framed = Vec::with_capacity(HEADER_LEN + payload.len() + 64);
    framed.extend_from_slice(AUTH_MAGIC);
    framed.push(INSTANCE_TAG);
    let len = u64::try_from(payload.len()).unwrap_or(u64::MAX);
    framed.extend_from_slice(&len.to_le_bytes());
    framed.extend_from_slice(payload);
    let tag = record_mac(key, INSTANCE_CACHE_DOMAIN, hex_key, &framed).to_hex();
    framed.extend_from_slice(tag.as_bytes());
    framed
}

fn decode_authenticated_instance(
    bytes: &[u8],
    hex_key: &str,
    key: &[u8; KEY_LEN],
) -> Option<Vec<u8>> {
    if bytes.len() < HEADER_LEN + 64 || &bytes[..5] != AUTH_MAGIC || bytes[5] != INSTANCE_TAG {
        return None;
    }
    let header_len: [u8; 8] = bytes[6..14].try_into().ok()?;
    let payload_len = usize::try_from(u64::from_le_bytes(header_len)).ok()?;
    if bytes.len() != HEADER_LEN + payload_len + 64 {
        return None;
    }
    let (body, tag_bytes) = bytes.split_at(bytes.len() - 64);
    let expected_mac = Digest::from_hex(std::str::from_utf8(tag_bytes).ok()?).ok()?;
    verify_record_mac(key, INSTANCE_CACHE_DOMAIN, hex_key, body, expected_mac)
        .then(|| body[HEADER_LEN..].to_vec())
}

/// Looks up the first matching persisted capability miss for `unit_key`, isolating shared stores per user.
#[must_use]
pub(crate) fn lookup_store_restart(
    store_root: &Path,
    unit_key: UnitKey,
    codec: &dyn PathCodec,
) -> Option<Capability> {
    let meta = fs::symlink_metadata(store_root).ok()?;
    let key = RecordKey::new(RecordKind::Restart, unit_key.digest());
    if is_owner_only_writable(&meta) {
        return Store::new(store_root.to_path_buf(), codec)
            .lookup_restart(key, store::digest_of)
            .first()
            .map(|entry| entry.capability().clone());
    }
    let user_cache =
        ContainedDirectory::open_existing_private(&store_root.join(user_cache_subdir_name()))
            .ok()?;
    Store::new(user_cache.path().to_path_buf(), codec)
        .lookup_restart(key, store::digest_of)
        .first()
        .map(|entry| entry.capability().clone())
}

/// Persists `miss` into `<store_root>`, partitioning shared stores into the caller's `0700` cache directory.
pub(crate) fn record_store_miss(
    store_root: &Path,
    miss: &CapabilityMiss,
    codec: &dyn PathCodec,
) -> Result<(), PathBuf> {
    let store = ContainedDirectory::open_root(store_root).map_err(|_| store_root.to_path_buf())?;
    let meta = fs::symlink_metadata(store_root).map_err(|_| store_root.to_path_buf())?;
    let user_cache;
    let root = if is_owner_only_writable(&meta) {
        store_root
    } else {
        let name = user_cache_subdir_name();
        user_cache = store
            .ensure_child(&name)
            .map_err(|_| store_root.join(name))?;
        user_cache.path()
    };
    let key = RecordKey::new(RecordKind::Restart, miss.unit_key().digest());
    Store::new(root.to_path_buf(), codec)
        .record_miss(key, miss.clone())
        .map(|_| ())
        .map_err(|error| error.path().cloned().unwrap_or_else(|| root.to_path_buf()))
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::path::PathBuf;

    use receipt::digest::Digest;
    use store::Store;

    use super::{
        PrivateInstanceCache, decode_authenticated_instance, encode_authenticated_instance,
        user_cache_subdir_name,
    };
    use crate::role::HOST_PATH_CODEC;

    fn temp_store_dir(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "crab-store-cache-{tag}-{}",
            platform::process::current_process_id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn check_authenticated_instance_framing_rejects_tamper_and_key_swaps() {
        let key_a = [0x11_u8; 32];
        let key_b = [0x22_u8; 32];
        let hex_1 = Digest::of(b"instance-1").to_hex();
        let hex_2 = Digest::of(b"instance-2").to_hex();
        let framed = encode_authenticated_instance(&hex_1, b"elf-object", &key_a);
        assert_eq!(
            decode_authenticated_instance(&framed, &hex_1, &key_a).as_deref(),
            Some(&b"elf-object"[..])
        );
        assert!(decode_authenticated_instance(&framed, &hex_2, &key_a).is_none());
        assert!(decode_authenticated_instance(&framed, &hex_1, &key_b).is_none());
        let mut tampered = framed;
        tampered[14] ^= 0xFF;
        assert!(decode_authenticated_instance(&tampered, &hex_1, &key_a).is_none());
    }

    fn check_private_instance_cache_isolates_and_rejects_unkeyed_records() {
        let store_dir = temp_store_dir("unkeyed-reject");
        let digest = Digest::of(b"fn-key");
        Store::new(store_dir.clone(), &HOST_PATH_CODEC)
            .publish_instance(digest, b"peer-unkeyed-object")
            .unwrap();
        assert!(PrivateInstanceCache::open_existing_for_read(&store_dir).is_none());
        let cache = PrivateInstanceCache::open_for_publish(&store_dir).unwrap();
        assert!(cache.read_instance(digest).is_none());
        cache.publish_instance(digest, b"verified-object").unwrap();
        let reopened = PrivateInstanceCache::open_existing_for_read(&store_dir).unwrap();
        assert_eq!(
            reopened.read_instance(digest).as_deref(),
            Some(&b"verified-object"[..])
        );
        let unkeyed_in_root = fs::read(store_dir.join("instance").join(digest.to_hex())).unwrap();
        let priv_record = store_dir
            .join(user_cache_subdir_name())
            .join("instance")
            .join(digest.to_hex());
        fs::write(&priv_record, &unkeyed_in_root).unwrap();
        assert!(reopened.read_instance(digest).is_none());
        let _ = fs::remove_dir_all(&store_dir);
    }

    #[test]
    fn authenticated_instance_framing_rejects_tamper_and_key_swaps() {
        check_authenticated_instance_framing_rejects_tamper_and_key_swaps();
    }

    #[test]
    fn private_instance_cache_isolates_and_rejects_unkeyed_records() {
        check_private_instance_cache_isolates_and_rejects_unkeyed_records();
    }
}
