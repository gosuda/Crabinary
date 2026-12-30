use super::{RecordKey, RecordKind, Store};
use crate::restart::CapabilityMiss;
use crate::test_codec::TEST_PATH_CODEC;
use proptest::prelude::*;
use receipt::digest::Digest;
use receipt::keys::UnitKey;
use std::path::PathBuf;

mod restart_lookup;

fn temp_store(tag: &str) -> (Store<'static>, PathBuf) {
    temp_store_with(tag, &TEST_PATH_CODEC)
}

fn temp_store_with<'a>(
    tag: &str,
    codec: &'a dyn crate::restart::PathCodec,
) -> (Store<'a>, PathBuf) {
    let root =
        std::env::temp_dir().join(format!("crabinary-store-test-{}-{tag}", std::process::id()));
    let _ = std::fs::remove_dir_all(&root);
    (Store::new(root.clone(), codec), root)
}

fn miss(unit: &UnitKey, capability: &str, source: &str) -> CapabilityMiss {
    CapabilityMiss::new(
        *unit,
        capability.parse().expect("capability parses"),
        vec![(PathBuf::from(source), Digest::of(source.as_bytes()))],
    )
}

#[test]
fn publishes_and_reads_instance_bytes() {
    check_publishes_and_reads_instance_bytes();
}

fn check_publishes_and_reads_instance_bytes() {
    let (store, root) = temp_store("instance");
    let digest = Digest::of(b"instance-key");
    assert_eq!(store.read_instance(digest).expect("absent reads"), None);
    store
        .publish_instance(digest, b"body-bytes")
        .expect("publish");
    assert_eq!(
        store.read_instance(digest).expect("read back"),
        Some(b"body-bytes".to_vec())
    );
    store
        .publish_instance(digest, b"body-bytes")
        .expect("equal republish");
    assert_eq!(
        store.read_instance(digest).expect("read again"),
        Some(b"body-bytes".to_vec())
    );
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corrupt_byte_is_rejected() {
    check_corrupt_byte_is_rejected();
}

fn check_corrupt_byte_is_rejected() {
    let (store, root) = temp_store("corrupt");
    let digest = Digest::of(b"corrupt-key");
    store.publish_instance(digest, b"payload").expect("publish");
    let path = root.join("instance").join(digest.to_hex());
    let mut bytes = std::fs::read(&path).expect("record bytes");
    let last = bytes.len() - 1;
    bytes[last] ^= 1;
    std::fs::write(&path, &bytes).expect("corrupt the record");
    assert!(matches!(
        store.read_instance(digest),
        Err(super::StoreError::Corrupt { .. })
    ));
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn concurrent_miss_writers_keep_both_entries() {
    check_concurrent_miss_writers_keep_both_entries();
}

fn check_concurrent_miss_writers_keep_both_entries() {
    let (store, root) = temp_store("concurrent");
    let unit = UnitKey::new(Digest::of(b"unit"));
    let key = RecordKey::new(RecordKind::Restart, unit.digest());
    let mut handles = Vec::new();
    for capability in ["generate.core", "generate.unwind"] {
        let store = store.clone();
        handles.push(std::thread::spawn(move || {
            store
                .record_miss(key, miss(&unit, capability, "src/lib.rs"))
                .expect("record miss");
        }));
    }
    for handle in handles {
        handle.join().expect("writer ends");
    }
    let entries = store
        .read_restart(key)
        .expect("restart reads")
        .expect("restart present");
    assert_eq!(entries.len(), 2);
    assert_eq!(entries[0].capability().name(), "core");
    assert_eq!(entries[1].capability().name(), "unwind");
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn verified_duplicate_skips_staging_but_a_changed_digest_does_not() {
    check_duplicate_publication();
}

fn check_duplicate_publication() {
    let (store, root) = temp_store("duplicate");
    let unit = UnitKey::new(Digest::of(b"unit"));
    let key = RecordKey::new(RecordKind::Restart, unit.digest());
    let first = miss(&unit, "generate.core", "a.rs");
    store.record_miss(key, first.clone()).expect("first miss");
    let other = miss(&unit, "generate.unwind", "b.rs");
    let expected = store.record_miss(key, other).expect("second miss");
    let temp = super::temp_path(&root.join("restart"), key);
    std::fs::create_dir(&temp).expect("block staging");
    let kept = store.record_miss(key, first.clone()).expect("repeat");
    assert_eq!(kept, expected);
    let (_, capability, mut sources) = first.into_parts();
    sources[0].1 = Digest::of(b"edited");
    let changed = CapabilityMiss::new(unit, capability, sources);
    let error = store.record_miss(key, changed).expect_err("needs staging");
    assert_eq!(error.path(), Some(&temp));
    assert_eq!(store.read_restart(key).expect("intact"), Some(expected));
    std::fs::remove_dir_all(root).expect("clean up");
}

#[test]
fn failed_lock_preserves_restart_bytes() {
    check_failed_lock_preserves_restart_bytes();
}

fn check_failed_lock_preserves_restart_bytes() {
    let (store, root) = temp_store("lockfail");
    let unit = UnitKey::new(Digest::of(b"unit"));
    let key = RecordKey::new(RecordKind::Restart, unit.digest());
    store
        .record_miss(key, miss(&unit, "generate.core", "a.rs"))
        .expect("first miss");
    let path = root.join("restart").join(unit.digest().to_hex());
    let before = std::fs::read(&path).expect("record before");
    let lock = root
        .join("locks")
        .join(format!("restart-{}.lock", unit.digest().to_hex()));
    let _ = std::fs::remove_file(&lock);
    std::fs::create_dir(&lock).expect("lock path becomes a directory");
    let error = store
        .record_miss(key, miss(&unit, "generate.unwind", "b.rs"))
        .expect_err("locked out update fails");
    assert_eq!(error.path(), Some(&lock));
    assert_eq!(std::fs::read(&path).expect("record after"), before);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn corrupt_restart_record_is_rebuilt_with_only_the_new_entry() {
    check_corrupt_restart_record_is_rebuilt_with_only_the_new_entry();
}

fn check_corrupt_restart_record_is_rebuilt_with_only_the_new_entry() {
    let (store, root) = temp_store("rebuild");
    let unit = UnitKey::new(Digest::of(b"unit"));
    let key = RecordKey::new(RecordKind::Restart, unit.digest());
    store
        .record_miss(key, miss(&unit, "generate.core", "a.rs"))
        .expect("first miss");
    let path = root.join("restart").join(unit.digest().to_hex());
    let mut bytes = std::fs::read(&path).expect("record bytes");
    bytes[20] ^= 1;
    std::fs::write(&path, &bytes).expect("corrupt the record");
    let merged = store
        .record_miss(key, miss(&unit, "generate.unwind", "b.rs"))
        .expect("rebuild");
    assert_eq!(merged.len(), 1);
    assert_eq!(merged[0].capability().name(), "unwind");
    assert_eq!(store.lookup_restart(key, |_| None).len(), 0);
    assert_eq!(store.lookup_restart(key, crate::digest_of).len(), 0);
    let _ = std::fs::remove_dir_all(root);
}

#[test]
fn failed_rename_preserves_destination() {
    check_failed_rename_preserves_destination();
}

fn check_failed_rename_preserves_destination() {
    let (store, root) = temp_store("renamefail");
    let digest = Digest::of(b"rename-key");
    store
        .publish_instance(digest, b"original")
        .expect("publish original");
    let instance_dir = root.join("instance");
    let path = instance_dir.join(digest.to_hex());
    std::fs::remove_file(&path).expect("replace destination");
    std::fs::create_dir(&path).expect("destination becomes a directory");
    let marker = path.join("marker");
    std::fs::write(&marker, b"marker-bytes").expect("write marker");
    let error = store
        .publish_instance(digest, b"replacement")
        .expect_err("rename onto a non-empty directory fails");
    assert_eq!(error.path(), Some(&path));
    assert_eq!(
        std::fs::read(&marker).expect("marker after"),
        b"marker-bytes".to_vec()
    );
    let mut names: Vec<String> = std::fs::read_dir(&instance_dir)
        .expect("instance dir reads")
        .map(|entry| {
            entry
                .expect("entry reads")
                .file_name()
                .to_string_lossy()
                .into_owned()
        })
        .collect();
    names.sort();
    assert_eq!(names, vec![digest.to_hex()]);
    let _ = std::fs::remove_dir_all(root);
}

proptest! {
    #[test]
    fn prop_instance_roundtrip(bytes in proptest::collection::vec(0u8..=255, 0..256)) {
        check_prop_instance_roundtrip(&bytes);
    }
}

fn check_prop_instance_roundtrip(bytes: &[u8]) {
    let (store, root) = temp_store("prop-instance");
    let digest = Digest::of(bytes);
    store
        .publish_instance(digest, bytes)
        .expect("publish arbitrary bytes");
    assert_eq!(
        store.read_instance(digest).expect("read back"),
        Some(bytes.to_vec())
    );
    if !bytes.is_empty() {
        let path = root.join("instance").join(digest.to_hex());
        let mut on_disk = std::fs::read(&path).expect("record bytes");
        let last = on_disk.len() - 1;
        on_disk[last] ^= 1;
        std::fs::write(&path, &on_disk).expect("corrupt the trailer");
        assert!(matches!(
            store.read_instance(digest),
            Err(super::StoreError::Corrupt { .. })
        ));
    }
    let _ = std::fs::remove_dir_all(root);
}

#[derive(Debug)]
struct Utf16LeCodec;

impl crate::restart::PathCodec for Utf16LeCodec {
    fn encode_path(&self, path: &std::path::Path) -> Vec<u8> {
        let mut out = Vec::new();
        for unit in path.to_string_lossy().encode_utf16() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    fn decode_path(&self, bytes: &[u8]) -> Option<PathBuf> {
        if !bytes.len().is_multiple_of(2) {
            return None;
        }
        let units: Vec<u16> = bytes
            .as_chunks::<2>()
            .0
            .iter()
            .map(|pair| u16::from_le_bytes(*pair))
            .collect();
        String::from_utf16(&units).ok().map(PathBuf::from)
    }
}

fn utf16le_collision_pair(unit: UnitKey) -> (CapabilityMiss, CapabilityMiss) {
    let cap: receipt::capability::Capability = "generate.core".parse().expect("capability parses");
    let d1 = Digest::of(b"d1");
    let d2 = Digest::from_hex(&"00".repeat(32)).expect("digest parses");
    let single = format!("a\u{3000}{}0b", "\u{3030}".repeat(31));
    assert!(!single.contains('\0'));
    let first = CapabilityMiss::new(
        unit,
        cap.clone(),
        vec![(PathBuf::from("a"), d1), (PathBuf::from("b"), d2)],
    );
    let second = CapabilityMiss::new(unit, cap, vec![(PathBuf::from(single), d1)]);
    (first, second)
}

#[test]
fn utf16le_collision_pair_is_canonical_and_deduplicated() {
    check_utf16le_collision_pair(&Utf16LeCodec, "utf16le");
}

#[cfg(windows)]
#[test]
fn windows_codec_collision_pair_is_canonical_and_deduplicated() {
    check_utf16le_collision_pair(&TEST_PATH_CODEC, "windows-codec");
}

fn check_utf16le_collision_pair(codec: &dyn crate::restart::PathCodec, tag: &str) {
    let unit = UnitKey::new(Digest::of(b"unit"));
    let key = RecordKey::new(RecordKind::Restart, unit.digest());
    let (first, second) = utf16le_collision_pair(unit);
    let (store_a, root_a) = temp_store_with(&format!("{tag}-a"), codec);
    store_a.record_miss(key, first.clone()).expect("first");
    store_a.record_miss(key, second.clone()).expect("second");
    store_a.record_miss(key, first.clone()).expect("dup first");
    let read_a = store_a
        .read_restart(key)
        .expect("read a")
        .expect("present a");
    assert_eq!(read_a, vec![first.clone(), second.clone()]);

    let (store_b, root_b) = temp_store_with(&format!("{tag}-b"), codec);
    store_b.record_miss(key, second.clone()).expect("second");
    store_b.record_miss(key, first.clone()).expect("first");
    let path_a = root_a.join("restart").join(key.digest().to_hex());
    let path_b = root_b.join("restart").join(key.digest().to_hex());
    assert_eq!(
        std::fs::read(path_a).expect("bytes a"),
        std::fs::read(path_b).expect("bytes b")
    );
    let non_canonical = crate::restart::encode(&[second, first], codec);
    assert_eq!(crate::restart::decode(&non_canonical, codec), None);
    let _ = std::fs::remove_dir_all(root_a);
    let _ = std::fs::remove_dir_all(root_b);
}

#[derive(Debug)]
struct RawCodec;

impl crate::restart::PathCodec for RawCodec {
    fn encode_path(&self, path: &std::path::Path) -> Vec<u8> {
        path.as_os_str().as_encoded_bytes().to_vec()
    }

    fn decode_path(&self, bytes: &[u8]) -> Option<PathBuf> {
        std::str::from_utf8(bytes).ok().map(PathBuf::from)
    }
}

#[test]
fn nul_byte_paths_keep_total_order_and_dedup() {
    check_nul_byte_paths_keep_total_order_and_dedup();
}

fn check_nul_byte_paths_keep_total_order_and_dedup() {
    let unit = UnitKey::new(Digest::of(b"unit"));
    let cap: receipt::capability::Capability = "generate.core".parse().expect("capability parses");
    let d1 = Digest::of(b"d1");
    let d2 = Digest::from_hex(&"00".repeat(32)).expect("digest parses");
    let single = format!("a\0{}\0b", "0".repeat(64));
    let first = CapabilityMiss::new(
        unit,
        cap.clone(),
        vec![(PathBuf::from("a"), d1), (PathBuf::from("b"), d2)],
    );
    let second = CapabilityMiss::new(unit, cap, vec![(PathBuf::from(single), d1)]);
    let mut fwd = vec![first.clone(), second.clone()];
    let mut rev = vec![second.clone(), first.clone()];
    crate::restart::sort_entries(&mut fwd, &RawCodec);
    crate::restart::sort_entries(&mut rev, &RawCodec);
    assert_eq!(fwd, rev);
    assert_eq!(fwd, vec![first.clone(), second.clone()]);
    let mut dup = vec![first.clone(), second.clone(), first.clone()];
    crate::restart::sort_entries(&mut dup, &RawCodec);
    assert_eq!(dup, vec![first.clone(), second.clone()]);
    let non_canonical = crate::restart::encode(&[second, first], &RawCodec);
    assert_eq!(crate::restart::decode(&non_canonical, &RawCodec), None);
}
