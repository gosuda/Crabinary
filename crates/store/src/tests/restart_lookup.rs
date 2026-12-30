use super::temp_store;
use crate::{CapabilityMiss, RecordKey, RecordKind, digest_of, sources_match};
use proptest::prelude::*;
use receipt::digest::Digest;
use receipt::keys::UnitKey;
use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

#[test]
fn lookup_keeps_only_misses_whose_sources_still_match() {
    check_overlapping_misses();
}

fn check_overlapping_misses() {
    let (store, root) = temp_store("restart-lookup");
    fs::create_dir(&root).expect("create source directory");
    let unit = UnitKey::new(Digest::of(b"unit"));
    let key = RecordKey::new(RecordKind::Restart, unit.digest());
    let [a, shared, c] = ["a.rs", "b.rs", "c.rs"].map(|name| {
        let path = root.join(name);
        fs::write(&path, name).expect("write original source");
        (path, Digest::of(name.as_bytes()))
    });
    let core = CapabilityMiss::new(
        unit,
        "generate.core".parse().expect("capability parses"),
        vec![a, shared.clone()],
    );
    let unwind = CapabilityMiss::new(
        unit,
        "generate.unwind".parse().expect("capability parses"),
        vec![shared, c],
    );
    store
        .record_miss(key, unwind.clone())
        .expect("record unwind");
    store.record_miss(key, core.clone()).expect("record core");
    let both = [core, unwind];
    let other = RecordKey::new(RecordKind::Restart, Digest::of(b"other unit"));
    assert_eq!(store.lookup_restart(other, digest_of), []);
    let lookup = || store.lookup_restart(key, digest_of);
    assert_eq!(lookup(), both);
    for (name, remaining) in [("a.rs", &both[1..]), ("b.rs", &[]), ("c.rs", &both[..1])] {
        let path = root.join(name);
        fs::write(&path, b"edit").expect("edit source");
        assert_eq!(lookup(), remaining, "edited {name}");
        fs::remove_file(&path).expect("remove source");
        assert_eq!(lookup(), remaining, "missing {name}");
        fs::write(&path, name).expect("write original source");
        assert_eq!(lookup(), both, "restored {name}");
    }
    fs::remove_dir_all(root).expect("clean up");
}

proptest! {
    #[test]
    fn prop_one_stale_source_invalidates_a_miss(
        bytes in proptest::collection::vec(any::<u8>(), 1..=16)
    ) {
        check_each_source(&bytes);
    }
}

fn check_each_source(bytes: &[u8]) {
    let sources: Vec<_> = bytes
        .iter()
        .enumerate()
        .map(|(i, byte)| (PathBuf::from(format!("{i}.rs")), Digest::of(&[*byte])))
        .collect();
    let entry = CapabilityMiss::new(
        UnitKey::new(Digest::of(b"unit")),
        "generate.core".parse().expect("capability parses"),
        sources.clone(),
    );
    let mut files: BTreeMap<_, _> = sources.iter().cloned().collect();
    let matches = |files: &BTreeMap<PathBuf, Digest>| {
        let read = |path: &Path| files.get(path).copied();
        (sources_match(&sources, read), entry.matches(read))
    };
    assert_eq!(matches(&files), (true, true));
    let edited = Digest::of(b"edit");
    for (path, digest) in &sources {
        files.remove(path);
        assert_eq!(matches(&files), (false, false), "missing {path:?}");
        files.insert(path.clone(), edited);
        assert_eq!(matches(&files), (false, false), "edited {path:?}");
        files.insert(path.clone(), *digest);
        assert_eq!(matches(&files), (true, true), "restored {path:?}");
    }
}
