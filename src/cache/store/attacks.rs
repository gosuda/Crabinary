mod admission;
use super::*;
use crate::adapter::{
    CodegenPath, ConfigId, DepReadEntry, DepReadKind, DevPolicyVersion, I09Summary, I10Summary,
    PassMask, SealedReadLog,
};
use crate::cache::{MANIFEST_FORMAT_VERSION, StoredArtifactEntry};
use std::os::unix::fs::PermissionsExt;

const OUTPUT: &str = "$TARGET/debug/lib.rmeta";
const TOOL: &str = "rustc-test";
const PAYLOAD: &[u8] = b"metadata";

fn hash(bytes: &[u8]) -> SnapshotHash {
    SnapshotHash::hash_bytes(bytes)
}

fn source_log() -> SealedReadLog {
    SealedReadLog::from_entries(&[DepReadEntry {
        kind: DepReadKind::SourceFile,
        key: "$WORKSPACE/src/lib.rs",
        value_hash: Some(hash(b"mod a;")),
    }])
    .unwrap()
}

fn sample() -> GenerationManifest {
    GenerationManifest {
        format_version: MANIFEST_FORMAT_VERSION,
        tool_version: TOOL.into(),
        k1: hash(b"key"),
        unit_id: UnitId(hash(b"unit")),
        config_id: ConfigId(hash(b"cfg")),
        codegen_path: CodegenPath::DevPolicy {
            version: DevPolicyVersion::V1,
            passes: PassMask::ALL,
        },
        read_log: source_log(),
        i09: I09Summary::default(),
        i10: I10Summary::default(),
        predecessor_generations: Vec::new(),
        artifacts: vec![StoredArtifactEntry {
            kind: ArtifactKind::Rmeta,
            logical_path: OUTPUT.to_owned(),
            blob_digest: hash(PAYLOAD),
            byte_len: PAYLOAD.len() as u64,
            mandatory: true,
            optional_omitted: false,
        }],
        completion_ok: true,
    }
}

fn sandbox() -> GenerationStore {
    let root = env::temp_dir().join(format!(
        "store-{}-{}",
        std::process::id(),
        UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed)
    ));
    GenerationStore::open(root).unwrap()
}

fn request() -> GenerationRequest<'static> {
    GenerationRequest {
        k1: hash(b"key"),
        unit_id: UnitId(hash(b"unit")),
        config_id: ConfigId(hash(b"cfg")),
        codegen_path: CodegenPath::DevPolicy {
            version: DevPolicyVersion::V1,
            passes: PassMask::ALL,
        },
        tool_version: TOOL,
        required_outputs: &[(ArtifactKind::Rmeta, OUTPUT)],
        predecessors: &[],
    }
}

fn stage(store: &GenerationStore) -> StagedGeneration<'_> {
    let mut staged = store.begin_stage(request()).unwrap();
    staged.stage_blob_bytes(PAYLOAD).unwrap();
    staged
}

fn publish(
    store: &GenerationStore,
    manifest: &GenerationManifest,
) -> Result<PublishOutcome, CrabinaryError> {
    stage(store).commit(manifest, || Ok(true))
}

fn lookup(store: &GenerationStore) -> LookupResult {
    store
        .lookup_k1(request(), &mut |entry: &DepReadEntry<'_>| {
            (entry.key == "$WORKSPACE/src/lib.rs").then_some(Some(hash(b"mod a;")))
        })
        .unwrap()
}

#[test]
fn existing_non_private_directories_are_not_trusted_or_chmodded() {
    let store = sandbox();
    for dir in [store.root().to_owned(), store.root().join("blobs")] {
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o755)).unwrap();
        assert!(GenerationStore::open(store.root().to_owned()).is_err());
        assert_eq!(fs::metadata(&dir).unwrap().mode() & 0o777, 0o755);
        fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    }
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn commit_rejects_missing_duplicate_unbound_or_escaping_outputs() {
    let mut accepted = Vec::new();
    for case in [
        "missing",
        "duplicate",
        "optional",
        "substitution",
        "wrong kind",
        "no log",
        "wrong stage",
        "bad version",
        "no predecessor",
        "negative source",
        "unsafe extra",
        "repeated separator",
        "internal dot",
        "absolute",
    ] {
        let store = sandbox();
        let mut m = sample();
        let mut extra = m.artifacts[0].clone();
        match case {
            "missing" => m.artifacts.clear(),
            "duplicate" => m.artifacts.push(extra),
            "optional" => m.artifacts[0].mandatory = false,
            "substitution" => m.artifacts[0].logical_path = "$TARGET/other.rmeta".into(),
            "wrong kind" => m.artifacts[0].kind = ArtifactKind::Object,
            "no log" => m.read_log = SealedReadLog::empty(),
            "wrong stage" => m.k1 = hash(b"different"),
            "bad version" => m.format_version = 42,
            "no predecessor" => m.predecessor_generations.push(hash(b"provisional")),
            "negative source" => {
                m.read_log = SealedReadLog::from_entries(&[DepReadEntry {
                    kind: DepReadKind::SourceFile,
                    key: "src/main.rs",
                    value_hash: None,
                }])
                .unwrap();
            }
            path => {
                extra.logical_path = match path {
                    "unsafe extra" => "$TARGET/../src/lib.rs",
                    "repeated separator" => "$TARGET/debug//lib.rmeta",
                    "internal dot" => "$TARGET/debug/./lib.rmeta",
                    _ => "/src/lib.rs",
                }
                .into();
                m.artifacts.push(extra);
            }
        }
        if publish(&store, &m).is_ok() {
            accepted.push(case);
        }
        assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
        fs::remove_dir_all(store.root()).unwrap();
    }
    assert!(
        accepted.is_empty(),
        "published invalid bundles: {accepted:?}"
    );
}

#[test]
fn checksum_valid_identity_substitutions_cannot_hit() {
    let mut hit = Vec::new();
    for case in [
        "filename",
        "unit",
        "config",
        "tool",
        "codegen",
        "output",
        "predecessor",
    ] {
        let store = sandbox();
        let mut m = sample();
        publish(&store, &m).unwrap();
        let key = m.generation_key();
        let path = store.manifest_path(m.k1, key);
        fs::remove_file(&path).unwrap();
        let mut candidate = path;
        match case {
            "filename" => candidate = store.manifest_path(m.k1, hash(b"unrelated")),
            "unit" => m.unit_id = UnitId(hash(b"other")),
            "config" => m.config_id = ConfigId(hash(b"other")),
            "tool" => m.tool_version = "earlier".into(),
            "codegen" => {
                m.codegen_path = CodegenPath::DevPolicy {
                    version: DevPolicyVersion::V1,
                    passes: PassMask::default(),
                }
            }
            "output" => m.artifacts.clear(),
            _ => m.predecessor_generations.push(hash(b"incomplete")),
        }
        fs::write(&candidate, m.to_bytes().unwrap()).unwrap();
        fs::set_permissions(&candidate, fs::Permissions::from_mode(0o444)).unwrap();
        if lookup(&store).decision == ReuseDecision::CacheHit {
            hit.push(case);
        }
        fs::remove_dir_all(store.root()).unwrap();
    }
    assert!(hit.is_empty(), "accepted substitutions: {hit:?}");
}

#[test]
fn changed_staged_bytes_cannot_be_promoted_under_the_original_digest() {
    let store = sandbox();
    let staged = stage(&store);
    let blob = fs::read_dir(store.root().join("staging"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let file = fs::read_dir(blob).unwrap().next().unwrap().unwrap().path();
    fs::remove_file(&file).unwrap();
    fs::write(&file, b"corrupt!").unwrap();
    fs::set_permissions(&file, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(matches!(
        staged.commit(&sample(), || Ok(true)),
        Err(CrabinaryError::CacheCorrupt { .. })
    ));
    assert!(!store.blob_path(hash(PAYLOAD)).exists());
    assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn disk_recheck_runs_while_the_generation_is_exclusively_locked() {
    let store = sandbox();
    let m = sample();
    let key = m.generation_key();
    let lock = open_lock_file(&store.lock_path(m.k1, key)).unwrap();
    let result = stage(&store)
        .commit(&m, || {
            assert_eq!(
                rustix::fs::flock(&lock, FlockOperation::NonBlockingLockShared),
                Err(Errno::WOULDBLOCK)
            );
            Ok(false)
        })
        .unwrap();
    assert_eq!(result, PublishOutcome::InputMutatedNotPublished);
    assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn recheck_io_failure_is_not_an_optional_store_write_failure() {
    let store = sandbox();
    let result = stage(&store).commit_or_degrade(&sample(), true, || {
        Err(CrabinaryError::io(
            "read changed source",
            io::ErrorKind::NotFound.into(),
        ))
    });
    assert!(
        matches!(result, Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound)
    );
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn unavailable_mandatory_blobs_fail_publication_even_when_target_outputs_exist() {
    for source in ["predecessor", "staged", "referenced"] {
        let store = sandbox();
        let _cleanup =
            std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
        publish(&store, &sample()).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        let parents = [&lease];
        let mut child = sample();
        child.k1 = hash(b"child");
        let mut plan = GenerationRequest {
            k1: child.k1,
            ..request()
        };
        if source == "predecessor" {
            child.predecessor_generations.push(lease.gen_key());
            plan.predecessors = &parents;
        }
        let mut staged = store.begin_stage(plan).unwrap();
        if source != "referenced" {
            staged.stage_blob_bytes(PAYLOAD).unwrap();
        }
        let missing = if source == "staged" {
            fs::read_dir(&staged.staging_dir)
                .unwrap()
                .next()
                .unwrap()
                .unwrap()
                .path()
        } else {
            store.blob_path(hash(PAYLOAD))
        };
        fs::remove_file(&missing).unwrap();
        let result = staged.commit_or_degrade(&child, true, || Ok(true));
        assert!(
            matches!(&result, Err(CrabinaryError::Io { source, path: Some(path), .. })
                if source.kind() == io::ErrorKind::NotFound && path == &missing),
            "{source}: {result:?}"
        );
        assert!(
            !store
                .manifest_path(child.k1, child.generation_key())
                .exists()
        );
    }
}

#[test]
fn quarantine_io_is_not_an_optional_cache_write() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    publish(&store, &sample()).unwrap();
    let lease = lookup(&store).outcome.into_stored().unwrap();
    let mut other = sample();
    let mut staged = store.begin_stage(request()).unwrap();
    other.artifacts[0].blob_digest = staged.stage_blob_bytes(b"conflict").unwrap();
    let dir = store.root().join("isolated");
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o500)).unwrap();
    let result = staged.commit_or_degrade(&other, true, || Ok(true));
    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(
        matches!(&result, Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::PermissionDenied),
        "{result:?}"
    );
    assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
    store.gc_unreferenced(|_| true).unwrap();
    assert_eq!(
        lease.read_optional_artifact(&sample().artifacts[0]),
        ReadOutcome::Stored(PAYLOAD.to_vec())
    );
    drop(lease);
    store.gc_unreferenced(|_| true).unwrap();
    assert_conflict_evidence(&store, other, b"conflict");
}

#[test]
fn prior_valid_destination_is_never_unlinked_when_replacing_from_itself() {
    let store = sandbox();
    publish(&store, &sample()).unwrap();
    let dst = store.blob_path(hash(PAYLOAD));
    let lease = lookup(&store).outcome.into_stored().unwrap();
    let _result = lease.materialize_blob(&sample().artifacts[0], &dst);
    assert_eq!(fs::read(&dst).unwrap(), PAYLOAD);
    assert_eq!(fs::read_dir(dst.parent().unwrap()).unwrap().count(), 1);
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn corruption_can_be_rebuilt_in_place_without_manual_cache_cleanup() {
    let store = sandbox();
    publish(&store, &sample()).unwrap();
    let blob = store.blob_path(hash(PAYLOAD));
    fs::remove_file(&blob).unwrap();
    fs::write(&blob, b"tampered").unwrap();
    fs::set_permissions(&blob, fs::Permissions::from_mode(0o444)).unwrap();
    assert_eq!(
        lookup(&store).decision,
        ReuseDecision::RecomputedCorruptIsolated
    );
    assert!(matches!(
        publish(&store, &sample()),
        Ok(PublishOutcome::Published { .. })
    ));
    assert_eq!(fs::read(blob).unwrap(), PAYLOAD);
    assert_eq!(lookup(&store).decision, ReuseDecision::CacheHit);
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn direct_republication_quarantines_invalid_manifests_without_poisoning_gc() {
    let m = sample();
    let mut checksum = m.to_bytes().unwrap();
    *checksum.last_mut().unwrap() ^= 1;
    for damage in [b"truncated".as_slice(), &checksum] {
        let store = sandbox();
        let _cleanup =
            std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
        publish(&store, &m).unwrap();
        let path = store.manifest_path(m.k1, m.generation_key());
        fs::remove_file(&path).unwrap();
        write_synced_readonly_file(&path, damage).unwrap();

        let result = publish(&store, &m);
        for _ in 0..2 {
            let report = store.gc_unreferenced(|_| false).unwrap();
            assert_eq!(report.retained_blobs, 1);
            assert_eq!(lookup(&store).decision, ReuseDecision::CacheHit);
        }
        assert!(
            matches!(result, Ok(PublishOutcome::Published { .. })),
            "{result:?}"
        );
        let quarantine = store.root().join("isolated").join(m.k1.to_string());
        let mut records = fs::read_dir(quarantine).unwrap();
        let rejected = records.next().unwrap().unwrap().path();
        assert!(records.next().is_none());
        assert_eq!(
            fs::read(rejected.join("rejected.manifest")).unwrap(),
            damage
        );
        assert!(!rejected.join("existing.manifest").exists());
        assert!(!rejected.join("incoming.manifest").exists());
        assert_eq!(store.gc_unreferenced(|_| true).unwrap().removed_blobs, 1);
    }
}

#[test]
fn direct_repair_waits_for_the_last_reader_and_requires_successful_quarantine() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let m = sample();
    publish(&store, &m).unwrap();
    let lease = lookup(&store).outcome.into_stored().unwrap();
    let path = store.manifest_path(m.k1, m.generation_key());
    fs::remove_file(&path).unwrap();
    write_synced_readonly_file(&path, b"damaged").unwrap();
    let mut other = sample();
    other.artifacts[0].blob_digest = hash(b"repaired");
    let repair = || {
        let mut staged = store.begin_stage(request()).unwrap();
        staged.stage_blob_bytes(b"repaired").unwrap();
        staged.commit_or_degrade(&other, true, || Ok(true))
    };
    let result = repair();
    assert!(matches!(result, Err(CrabinaryError::Io { source, .. })
        if source.kind() == io::ErrorKind::WouldBlock));
    for _ in 0..2 {
        let report = store.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.skipped_active_generations, 1);
        assert_eq!((report.removed_generations, report.removed_blobs), (0, 0));
        assert_eq!(fs::read(&path).unwrap(), b"damaged");
        assert_eq!(
            lease.read_optional_artifact(&m.artifacts[0]),
            ReadOutcome::Stored(PAYLOAD.to_vec())
        );
    }
    drop(lease);

    let isolated = store.root().join("isolated");
    fs::set_permissions(&isolated, fs::Permissions::from_mode(0o500)).unwrap();
    let blocked = repair();
    fs::set_permissions(&isolated, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(blocked, Err(CrabinaryError::Io { source, .. })
        if source.kind() == io::ErrorKind::PermissionDenied));
    assert_eq!(fs::read(&path).unwrap(), b"damaged");
    assert!(matches!(
        repair(),
        Ok(CachePublishStatus::Cached(PublishOutcome::Published { .. }))
    ));
    for _ in 0..2 {
        let report = store.gc_unreferenced(|_| false).unwrap();
        assert_eq!(report.retained_blobs, 1);
        assert_eq!(
            lookup(&store).outcome.into_stored().unwrap().manifest(),
            &other
        );
    }
    assert!(!store.blob_path(hash(PAYLOAD)).exists());
}

#[test]
fn untraceable_lease_pins_unleased_predecessor_and_optional_artifacts_until_repair() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let mut parent = sample();
    let mut first = stage(&store);
    parent.artifacts.push(StoredArtifactEntry {
        kind: ArtifactKind::Other,
        logical_path: "$TARGET/debug/symbols".into(),
        blob_digest: first.stage_blob_bytes(b"names").unwrap(),
        byte_len: 5,
        mandatory: false,
        optional_omitted: false,
    });
    first.commit(&parent, || Ok(true)).unwrap();
    let mut child = sample();
    child.k1 = hash(b"child");
    child.predecessor_generations.push(parent.generation_key());
    let plan = GenerationRequest {
        k1: child.k1,
        ..request()
    };
    let lease = {
        let predecessor = lookup(&store).outcome.into_stored().unwrap();
        let bound = GenerationRequest {
            predecessors: &[&predecessor],
            ..plan
        };
        let mut stage = store.begin_stage(bound).unwrap();
        child.artifacts[0].blob_digest = stage.stage_blob_bytes(b"original").unwrap();
        stage.commit(&child, || Ok(true)).unwrap();
        store
            .lookup_k1(bound, &mut |_: &DepReadEntry<'_>| {
                Some(Some(hash(b"mod a;")))
            })
            .unwrap()
            .outcome
            .into_stored()
            .unwrap()
    };
    let path = store.manifest_path(child.k1, lease.gen_key());
    fs::remove_file(&path).unwrap();
    write_synced_readonly_file(&path, b"damaged").unwrap();
    let repair = || {
        let predecessor = lookup(&store).outcome.into_stored().unwrap();
        let bound = GenerationRequest {
            predecessors: &[&predecessor],
            ..plan
        };
        let mut stage = store.begin_stage(bound).unwrap();
        let mut repaired = child.clone();
        repaired.artifacts[0].blob_digest = stage.stage_blob_bytes(b"repaired").unwrap();
        stage.commit(&repaired, || Ok(true))
    };
    assert!(matches!(repair(), Err(CrabinaryError::Io { source, .. })
        if source.kind() == io::ErrorKind::WouldBlock));
    let isolated = store.root().join("isolated");
    fs::set_permissions(&isolated, fs::Permissions::from_mode(0o500)).unwrap();
    let blocked = store.gc_unreferenced(|_| true);
    fs::set_permissions(&isolated, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(blocked, Err(CrabinaryError::Io { source, .. })
        if source.kind() == io::ErrorKind::PermissionDenied));
    for _ in 0..2 {
        let report = store.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.skipped_active_generations, 1);
        assert_eq!((report.removed_generations, report.removed_blobs), (0, 0));
        assert_eq!(
            lease.read_optional_artifact(&child.artifacts[0]),
            ReadOutcome::Stored(b"original".to_vec())
        );
        let predecessor = lookup(&store).outcome.into_stored().unwrap();
        assert_eq!(predecessor.manifest(), &parent);
        assert_eq!(
            predecessor.read_optional_artifact(&parent.artifacts[1]),
            ReadOutcome::Stored(b"names".to_vec())
        );
    }
    drop(lease);
    assert!(matches!(repair(), Ok(PublishOutcome::Published { .. })));
    let report = store.gc_unreferenced(|m| m.k1 == parent.k1).unwrap();
    assert_eq!((report.removed_generations, report.removed_blobs), (0, 1));
    assert!(!store.blob_path(hash(b"original")).exists());
    let report = store.gc_unreferenced(|_| true).unwrap();
    assert_eq!((report.removed_generations, report.removed_blobs), (2, 3));
    assert!(!store.blob_path(hash(b"names")).exists());
    assert!(!store.blob_path(hash(PAYLOAD)).exists());
}

#[test]
fn a_missing_pending_side_cannot_orphan_a_retired_reader() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let m = sample();
    publish(&store, &m).unwrap();
    let lease = lookup(&store).outcome.into_stored().unwrap();
    let mut staged = store.begin_stage(request()).unwrap();
    let mut incoming = sample();
    incoming.artifacts[0].blob_digest = staged.stage_blob_bytes(b"conflict").unwrap();
    let root = store.root().join("isolated");
    fs::set_permissions(&root, fs::Permissions::from_mode(0o500)).unwrap();
    let result = staged.commit(&incoming, || Ok(true));
    fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
    assert!(matches!(result, Err(CrabinaryError::Io { source, .. })
        if source.kind() == io::ErrorKind::PermissionDenied));
    let pair = fs::read_dir(store.generation_dir(m.k1))
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_dir())
        .unwrap();
    let old = pair.join("existing.manifest");
    let saved = store.root().join("disputed");
    fs::rename(&old, &saved).unwrap();
    let check_refusal = || {
        for _ in 0..2 {
            let result = store.gc_unreferenced(|_| true);
            assert_eq!(
                lease.read_optional_artifact(&m.artifacts[0]),
                ReadOutcome::Stored(PAYLOAD.to_vec())
            );
            assert!(matches!(result, Err(CrabinaryError::CacheCorrupt { .. })));
        }
    };
    check_refusal();
    publish(&store, &m).unwrap();
    let successor = lookup(&store).outcome.into_stored().unwrap();
    let publication = store.manifest_path(m.k1, successor.gen_key());
    fs::remove_file(&publication).unwrap();
    write_synced_readonly_file(&publication, b"damaged").unwrap();
    check_refusal();
    drop(successor);
    fs::rename(saved, old).unwrap();
    assert_eq!(store.gc_unreferenced(|_| true).unwrap().retained_blobs, 2);
    assert_conflict_evidence(&store, incoming, b"conflict");
}

#[test]
fn an_interrupted_incoming_record_is_not_a_committed_conflict() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let m = sample();
    publish(&store, &m).unwrap();
    let lease = lookup(&store).outcome.into_stored().unwrap();
    let mut incoming = sample();
    let mut staged = store.begin_stage(request()).unwrap();
    incoming.artifacts[0].blob_digest = staged.stage_blob_bytes(b"conflict").unwrap();
    assert_eq!(
        staged.commit(&incoming, || Ok(false)).unwrap(),
        PublishOutcome::InputMutatedNotPublished
    );
    let pending = unique_dir(&store.generation_dir(m.k1), lease.gen_key()).unwrap();
    write_synced_readonly_file(
        &pending.join("incoming.manifest"),
        &incoming.to_bytes().unwrap(),
    )
    .unwrap();

    for _ in 0..2 {
        let report = store.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.skipped_active_generations, 1);
        assert_eq!(report.retained_blobs, 1);
        assert_eq!(lookup(&store).outcome.into_stored().unwrap().manifest(), &m);
        assert_eq!(
            lease.read_optional_artifact(&m.artifacts[0]),
            ReadOutcome::Stored(PAYLOAD.to_vec())
        );
    }
    assert!(!pending.exists());
    assert!(!store.blob_path(hash(b"conflict")).exists());
}

fn interrupt_conflict(store: &GenerationStore, existing: &Path) -> GenerationManifest {
    let mut staged = store.begin_stage(request()).unwrap();
    let mut incoming = sample();
    incoming.artifacts[0].blob_digest = staged.stage_blob_bytes(b"conflict").unwrap();
    assert_eq!(
        staged.commit(&incoming, || Ok(false)).unwrap(),
        PublishOutcome::InputMutatedNotPublished
    );
    let k1 = incoming.k1;
    let prepared = unique_dir(&store.generation_dir(k1), incoming.generation_key()).unwrap();
    let old = prepared.join("existing.manifest");
    fs::hard_link(existing, old).unwrap();
    write_synced_readonly_file(
        &prepared.join("incoming.manifest"),
        &incoming.to_bytes().unwrap(),
    )
    .unwrap();
    let sealed = prepared.with_extension("sealed");
    fs::rename(prepared, &sealed).unwrap();
    incoming
}

#[test]
fn a_sealed_parent_cannot_authorize_a_staged_child_before_recovery() {
    for degrade in [true, false] {
        let store = sandbox();
        let _cleanup =
            std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
        publish(&store, &sample()).unwrap();
        let old = lookup(&store).outcome.into_stored().unwrap();
        let mut child = sample();
        child.k1 = hash(b"child");
        child.predecessor_generations.push(old.gen_key());
        let plan = GenerationRequest {
            k1: child.k1,
            predecessors: &[&old],
            ..request()
        };
        let staged = store.begin_stage(plan).unwrap();
        let incoming = interrupt_conflict(
            &store,
            &store.manifest_path(old.manifest().k1, old.gen_key()),
        );
        let result = if degrade {
            staged.commit_or_degrade(&child, true, || Ok(true))
        } else {
            staged
                .commit(&child, || Ok(true))
                .map(CachePublishStatus::Cached)
        };
        assert!(
            matches!(result, Err(CrabinaryError::InvalidInput { .. })),
            "{result:?}"
        );
        assert!(
            !store
                .manifest_path(child.k1, child.generation_key())
                .exists()
        );
        assert!(!lookup(&store).outcome.is_stored());
        for _ in 0..2 {
            assert_eq!(store.gc_unreferenced(|_| true).unwrap().retained_blobs, 2);
            assert_eq!(
                old.read_optional_artifact(&old.manifest().artifacts[0]),
                ReadOutcome::Stored(PAYLOAD.to_vec())
            );
        }
        assert_conflict_evidence(&store, incoming, b"conflict");
    }
}

#[test]
fn an_identical_writer_cannot_reuse_a_sealed_publication() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    publish(&store, &sample()).unwrap();
    let old = lookup(&store).outcome.into_stored().unwrap();
    let incoming = interrupt_conflict(
        &store,
        &store.manifest_path(old.manifest().k1, old.gen_key()),
    );
    drop(old);
    let result = stage(&store).commit_or_degrade(&sample(), true, || Ok(true));
    assert!(
        matches!(result, Err(CrabinaryError::CacheConflict { .. })),
        "{result:?}"
    );
    assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
    store.gc_unreferenced(|_| false).unwrap();
    assert_conflict_evidence(&store, incoming, b"conflict");
    assert!(matches!(
        publish(&store, &sample()),
        Ok(PublishOutcome::Published { .. })
    ));
    assert_eq!(lookup(&store).decision, ReuseDecision::CacheHit);
}

#[test]
fn recovery_retires_only_the_disputed_publication_not_a_same_key_successor() {
    for still_disputed in [true, false] {
        let store = sandbox();
        let _cleanup =
            std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
        let m = sample();
        publish(&store, &m).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        let mut child = sample();
        child.k1 = hash(b"child");
        child.predecessor_generations.push(lease.gen_key());
        let plan = GenerationRequest {
            k1: child.k1,
            predecessors: &[&lease],
            ..request()
        };
        store
            .begin_stage(plan)
            .unwrap()
            .commit(&child, || Ok(true))
            .unwrap();
        let staged = store.begin_stage(plan).unwrap();
        let publication = store.manifest_path(m.k1, lease.gen_key());
        let previous = store.root().join("previous.manifest");
        if !still_disputed {
            write_synced_readonly_file(&previous, &m.to_bytes().unwrap()).unwrap();
            fs::hard_link(&publication, store.root().join("unrelated-link")).unwrap();
        }
        let incoming = interrupt_conflict(
            &store,
            if still_disputed {
                &publication
            } else {
                &previous
            },
        );
        let result = lookup(&store);
        assert_eq!(result.outcome.is_stored(), !still_disputed);
        assert!(result.comparison.is_none());
        let mut changed = |_: &DepReadEntry<'_>| Some(Some(hash(b"changed")));
        let comparison = store.lookup_k1(request(), &mut changed).unwrap().comparison;
        assert_eq!(comparison.is_some(), !still_disputed);
        let mut current = |_: &DepReadEntry<'_>| Some(Some(hash(b"mod a;")));
        assert_eq!(
            store
                .lookup_k1(plan, &mut current)
                .unwrap()
                .outcome
                .is_stored(),
            !still_disputed
        );
        let result = staged.commit_or_degrade(&child, true, || Ok(true));
        if still_disputed {
            assert!(
                matches!(result, Err(CrabinaryError::InvalidInput { .. })),
                "{result:?}"
            );
        } else {
            assert!(
                matches!(
                    result,
                    Ok(CachePublishStatus::Cached(
                        PublishOutcome::AlreadyPublished { .. }
                    ))
                ),
                "{result:?}"
            );
        }

        for _ in 0..2 {
            let report = store.gc_unreferenced(|_| false).unwrap();
            assert_eq!(report.retained_blobs, 2);
            assert_eq!(lookup(&store).outcome.is_stored(), !still_disputed);
            assert_eq!(
                lease.read_optional_artifact(&m.artifacts[0]),
                ReadOutcome::Stored(PAYLOAD.to_vec())
            );
        }
        assert_conflict_evidence(&store, incoming, b"conflict");
    }
}

#[test]
fn a_conflict_during_ordered_validation_withholds_reuse_even_when_seal_sync_fails() {
    for fail_sync in [true, false] {
        let store = sandbox();
        let _cleanup =
            std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
        let original = sample();
        publish(&store, &original).unwrap();
        let old = lookup(&store).outcome.into_stored().unwrap();
        let dir = store.generation_dir(original.k1);
        let mut incoming = sample();
        let result = store
            .lookup_k1(request(), &mut |_: &DepReadEntry<'_>| {
                let mut staged = store.begin_stage(request()).unwrap();
                incoming.artifacts[0].blob_digest = staged.stage_blob_bytes(b"conflict").unwrap();
                let conflict = staged.commit_or_degrade(&incoming, true, || {
                    if fail_sync {
                        fs::set_permissions(&dir, fs::Permissions::from_mode(0o300)).unwrap();
                    }
                    Ok(true)
                });
                if fail_sync {
                    fs::set_permissions(&dir, fs::Permissions::from_mode(0o700)).unwrap();
                    assert!(
                        matches!(&conflict, Err(CrabinaryError::Io { source, path: Some(path), .. })
                    if source.kind() == io::ErrorKind::PermissionDenied && path == &dir),
                        "{conflict:?}"
                    );
                    assert!(store.manifest_path(original.k1, old.gen_key()).exists());
                } else {
                    assert!(matches!(
                        conflict,
                        Err(CrabinaryError::CacheConflict { .. })
                    ));
                }
                Some(Some(hash(b"mod a;")))
            })
            .unwrap();
        assert_eq!(result.decision, ReuseDecision::RecomputedCacheMiss);
        assert!(!result.outcome.is_stored());
        assert!(!lookup(&store).outcome.is_stored());
        for _ in 0..2 {
            assert_eq!(store.gc_unreferenced(|_| true).unwrap().retained_blobs, 2);
            assert_eq!(
                old.read_optional_artifact(&original.artifacts[0]),
                ReadOutcome::Stored(PAYLOAD.to_vec())
            );
        }
        assert_conflict_evidence(&store, incoming, b"conflict");
        assert!(matches!(
            publish(&store, &original),
            Ok(PublishOutcome::Published { .. })
        ));
        assert_eq!(lookup(&store).decision, ReuseDecision::CacheHit);
    }
}

#[test]
fn failed_archival_keeps_the_retired_lease_distinct_from_its_successor() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    publish(&store, &sample()).unwrap();
    let old = lookup(&store).outcome.into_stored().unwrap();
    let mut child = sample();
    child.k1 = hash(b"child");
    child.predecessor_generations.push(old.gen_key());
    let plan = GenerationRequest {
        k1: child.k1,
        predecessors: &[&old],
        ..request()
    };
    let staged = store.begin_stage(plan).unwrap();
    let mut disputed = store.begin_stage(request()).unwrap();
    let mut incoming = sample();
    incoming.artifacts[0].blob_digest = disputed.stage_blob_bytes(b"conflict").unwrap();
    let isolated = store.root().join("isolated");
    fs::set_permissions(&isolated, fs::Permissions::from_mode(0o500)).unwrap();
    let failure = disputed.commit_or_degrade(&incoming, true, || Ok(true));
    assert!(matches!(failure, Err(CrabinaryError::Io { source, .. })
        if source.kind() == io::ErrorKind::PermissionDenied));
    assert!(matches!(
        publish(&store, &sample()),
        Ok(PublishOutcome::Published { .. })
    ));
    let fresh = lookup(&store).outcome.into_stored().unwrap();
    assert_eq!(old.manifest(), fresh.manifest());
    assert!(matches!(
        staged.commit_or_degrade(&child, true, || Ok(true)),
        Err(CrabinaryError::InvalidInput { .. })
    ));
    let current = GenerationRequest {
        predecessors: &[&fresh],
        ..plan
    };
    store
        .begin_stage(current)
        .unwrap()
        .commit(&child, || Ok(true))
        .unwrap();
    fs::set_permissions(&isolated, fs::Permissions::from_mode(0o700)).unwrap();
    for _ in 0..2 {
        store.gc_unreferenced(|_| false).unwrap();
        assert_eq!(lookup(&store).decision, ReuseDecision::CacheHit);
        assert_eq!(
            old.read_optional_artifact(&old.manifest().artifacts[0]),
            ReadOutcome::Stored(PAYLOAD.to_vec())
        );
    }
    assert_conflict_evidence(&store, incoming, b"conflict");
}

#[test]
fn repeated_disagreements_survive_interrupted_archival_as_independent_pairs() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let m = sample();
    let root = store.root().join("isolated");
    let mut expected = HashSet::new();
    for bytes in [b"conflict", b"distinct", b"diverged"] {
        publish(&store, &m).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        let mut incoming = sample();
        let mut staged = store.begin_stage(request()).unwrap();
        incoming.artifacts[0].blob_digest = staged.stage_blob_bytes(bytes).unwrap();
        if expected.is_empty() {
            fs::set_permissions(&root, fs::Permissions::from_mode(0o500)).unwrap();
            let result = staged.commit_or_degrade(&incoming, true, || Ok(true));
            fs::set_permissions(&root, fs::Permissions::from_mode(0o700)).unwrap();
            assert!(matches!(result, Err(CrabinaryError::Io { source, .. })
                if source.kind() == io::ErrorKind::PermissionDenied));
        } else {
            assert!(matches!(
                staged.commit(&incoming, || Ok(true)),
                Err(CrabinaryError::CacheConflict { .. })
            ));
        }
        expected.insert(bytes.as_slice());
        assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
        for _ in 0..2 {
            let report = store.gc_unreferenced(|_| true).unwrap();
            assert_eq!(report.retained_blobs, 1 + expected.len());
            assert_eq!(
                lease.read_optional_artifact(&m.artifacts[0]),
                ReadOutcome::Stored(PAYLOAD.to_vec())
            );
        }
    }
    for pair in fs::read_dir(root.join(m.k1.to_string())).unwrap() {
        let pair = pair.unwrap().path();
        let original =
            GenerationManifest::decode(&fs::read(pair.join("existing.manifest")).unwrap()).unwrap();
        let incoming =
            GenerationManifest::decode(&fs::read(pair.join("incoming.manifest")).unwrap()).unwrap();
        assert_eq!(original, m);
        assert_eq!(incoming.generation_key(), m.generation_key());
        let blob = fs::read(store.blob_path(incoming.artifacts[0].blob_digest)).unwrap();
        assert_eq!(hash(&blob), incoming.artifacts[0].blob_digest);
        assert!(expected.remove(blob.as_slice()));
    }
    assert!(expected.is_empty());
}

#[test]
fn a_damaged_leased_manifest_cannot_lose_its_blobs_to_gc() {
    let store = sandbox();
    let m = sample();
    publish(&store, &m).unwrap();
    let live = lookup(&store);
    assert_eq!(live.decision, ReuseDecision::CacheHit);
    let path = store.manifest_path(m.k1, m.generation_key());
    fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&path, b"interrupted").unwrap();
    let _gc = store.gc_unreferenced(|_| true);
    assert_eq!(fs::read(store.blob_path(hash(PAYLOAD))).unwrap(), PAYLOAD);
    drop(live);
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn damaged_quarantine_cannot_orphan_retired_readers_or_discard_the_disagreement() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    publish(&store, &sample()).unwrap();
    let old = lookup(&store).outcome.into_stored().unwrap();
    let mut disputed = store.begin_stage(request()).unwrap();
    let mut incoming = sample();
    incoming.artifacts[0].blob_digest = disputed.stage_blob_bytes(b"conflict").unwrap();
    assert!(matches!(
        disputed.commit(&incoming, || Ok(true)),
        Err(CrabinaryError::CacheConflict { .. })
    ));
    let isolated = fs::read_dir(store.root().join("isolated").join(incoming.k1.to_string()))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    for name in ["existing.manifest", "incoming.manifest"] {
        let path = isolated.join(name);
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        let result = store.gc_unreferenced(|_| true);
        assert_eq!(
            old.read_optional_artifact(&sample().artifacts[0]),
            ReadOutcome::Stored(PAYLOAD.to_vec())
        );
        assert_eq!(
            fs::read(store.blob_path(hash(b"conflict"))).unwrap(),
            b"conflict"
        );
        assert!(matches!(result, Err(CrabinaryError::CacheCorrupt { .. })));
        fs::set_permissions(path, fs::Permissions::from_mode(0o444)).unwrap();
    }
}

#[test]
fn identical_republication_does_not_revalidate_a_retired_parent() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    publish(&store, &sample()).unwrap();
    let old = lookup(&store).outcome.into_stored().unwrap();
    let mut child = sample();
    child.k1 = hash(b"child");
    child.predecessor_generations.push(old.gen_key());
    let plan = GenerationRequest {
        k1: child.k1,
        predecessors: &[&old],
        ..request()
    };
    let staged = store.begin_stage(plan).unwrap();
    let mut disputed = store.begin_stage(request()).unwrap();
    let mut incoming = sample();
    incoming.artifacts[0].blob_digest = disputed.stage_blob_bytes(b"conflict").unwrap();
    assert!(matches!(
        disputed.commit(&incoming, || Ok(true)),
        Err(CrabinaryError::CacheConflict { .. })
    ));
    publish(&store, &sample()).unwrap();
    let fresh = lookup(&store).outcome.into_stored().unwrap();
    assert_eq!(fresh.manifest(), old.manifest());
    let result = staged.commit_or_degrade(&child, true, || Ok(true));
    assert!(
        matches!(result, Err(CrabinaryError::InvalidInput { .. })),
        "{result:?}"
    );
    let current = GenerationRequest {
        predecessors: &[&fresh],
        ..plan
    };
    store
        .begin_stage(current)
        .unwrap()
        .commit(&child, || Ok(true))
        .unwrap();
    let mut resolver = |_: &DepReadEntry<'_>| Some(Some(hash(b"mod a;")));
    assert!(
        !store
            .lookup_k1(plan, &mut resolver)
            .unwrap()
            .outcome
            .is_stored()
    );
    assert!(
        store
            .lookup_k1(current, &mut resolver)
            .unwrap()
            .outcome
            .is_stored()
    );
}

#[test]
fn a_historical_conflict_cannot_authorize_sweeping_a_new_lease_for_the_same_key() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let mut manifest = sample();
    publish(&store, &manifest).unwrap();
    let mut disputed = store.begin_stage(request()).unwrap();
    manifest.artifacts[0].blob_digest = disputed.stage_blob_bytes(b"conflict").unwrap();
    assert!(matches!(
        disputed.commit(&manifest, || Ok(true)),
        Err(CrabinaryError::CacheConflict { .. })
    ));
    let mut fresh = store.begin_stage(request()).unwrap();
    manifest.artifacts[0].blob_digest = fresh.stage_blob_bytes(b"repaired").unwrap();
    fresh.commit(&manifest, || Ok(true)).unwrap();
    let lease = lookup(&store).outcome.into_stored().unwrap();
    fs::remove_file(store.manifest_path(manifest.k1, lease.gen_key())).unwrap();
    let _collection = store.gc_unreferenced(|_| true);
    assert_eq!(
        lease.read_optional_artifact(&manifest.artifacts[0]),
        ReadOutcome::Stored(b"repaired".to_vec())
    );
}

#[test]
fn leases_pin_predecessors_and_never_upgrade_into_their_own_writer() {
    let store = sandbox();
    let parent = sample();
    publish(&store, &parent).unwrap();
    let lease = lookup(&store).outcome.into_stored().unwrap();
    let blocked = publish(&store, &parent);
    assert!(
        matches!(blocked, Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::WouldBlock)
    );
    let mut child = sample();
    child.k1 = hash(b"child");
    child.predecessor_generations.push(lease.gen_key());
    let expected = GenerationRequest {
        k1: child.k1,
        predecessors: &[&lease],
        ..request()
    };
    store
        .begin_stage(expected)
        .unwrap()
        .commit(&child, || Ok(true))
        .unwrap();
    let orphan = GenerationRequest {
        k1: child.k1,
        ..request()
    };
    let mut current = |_: &DepReadEntry<'_>| Some(Some(hash(b"mod a;")));
    assert!(
        !store
            .lookup_k1(orphan, &mut current)
            .unwrap()
            .outcome
            .is_stored()
    );
    assert!(
        store
            .lookup_k1(expected, &mut current)
            .unwrap()
            .outcome
            .is_stored()
    );
    drop(lease);
    assert_eq!(
        store
            .gc_unreferenced(|m| m.k1 == parent.k1)
            .unwrap()
            .removed_generations,
        0
    );
    assert_eq!(lookup(&store).decision, ReuseDecision::CacheHit);
    assert_eq!(
        store.gc_unreferenced(|_| true).unwrap().removed_generations,
        2
    );
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn comparison_streams_only_pinned_intact_artifacts_from_a_miss() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let old = sample();
    publish(&store, &old).unwrap();
    assert!(lookup(&store).comparison.is_none());
    let mut changed = |_: &DepReadEntry<'_>| Some(Some(hash(b"changed")));
    let miss = store.lookup_k1(request(), &mut changed).unwrap();
    let evidence = miss.comparison.unwrap();
    assert_eq!(evidence.manifest(), &old);
    let entry = &old.artifacts[0];
    let mut file = evidence.open_artifact(entry).unwrap();
    let mut bytes = Vec::new();
    io::copy(&mut file, &mut bytes).unwrap();
    assert_eq!(bytes, PAYLOAD);
    assert!(file.write_all(b"change").is_err());
    let mut foreign = entry.clone();
    foreign.logical_path = "$TARGET/debug/foreign".into();
    assert!(matches!(
        evidence.open_artifact(&foreign),
        Err(CrabinaryError::InvalidInput { .. })
    ));
    let blob = store.blob_path(entry.blob_digest);
    fs::remove_file(&blob).unwrap();
    fs::write(&blob, b"tampered").unwrap();
    fs::set_permissions(&blob, fs::Permissions::from_mode(0o444)).unwrap();
    assert!(matches!(
        evidence.open_artifact(entry),
        Err(CrabinaryError::CacheCorrupt { .. })
    ));
    drop(evidence);
    let damaged = store.lookup_k1(request(), &mut changed).unwrap();
    assert!(damaged.comparison.is_none());
    assert_eq!(damaged.decision, ReuseDecision::RecomputedCorruptIsolated);
}

#[test]
fn lookup_isolates_a_later_missing_output_without_resolving_its_reads() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let first = sample();
    publish(&store, &first).unwrap();
    let mut other = sample();
    other.read_log = SealedReadLog::from_entries(&[DepReadEntry {
        kind: DepReadKind::SourceFile,
        key: "$WORKSPACE/src/other.rs",
        value_hash: Some(hash(b"mod b;")),
    }])
    .unwrap();
    let mut staged = store.begin_stage(request()).unwrap();
    other.artifacts[0].blob_digest = staged.stage_blob_bytes(b"separate").unwrap();
    staged.commit(&other, || Ok(true)).unwrap();

    let mut candidates = [first, other];
    candidates.sort_by_key(GenerationManifest::generation_key);
    let [intact, damaged] = &candidates;
    let expected = intact.read_log.iter().next().unwrap();
    let path = store.manifest_path(damaged.k1, damaged.generation_key());
    fs::remove_file(store.blob_path(damaged.artifacts[0].blob_digest)).unwrap();

    for attempt in 0..2 {
        let mut visits = 0;
        let miss = store
            .lookup_k1(request(), &mut |entry: &DepReadEntry<'_>| {
                assert_eq!(entry.key, expected.key);
                visits += 1;
                Some(None)
            })
            .unwrap();
        assert_eq!(visits, 1);
        assert_eq!(miss.decision, ReuseDecision::RecomputedInputChanged);
        assert!(matches!(
            miss.outcome,
            ReadOutcome::Rejected(RejectionReason::UnverifiableInput)
        ));
        assert_eq!(miss.first_changed_input.as_deref(), Some(expected.key));
        assert_eq!(
            miss.comparison.as_ref().map(ComparisonLease::manifest),
            Some(intact)
        );
        assert!(!path.try_exists().unwrap());
        if attempt == 0 {
            assert!(miss.isolated_path.unwrap().is_dir());
        }
    }
}

#[test]
fn changed_inputs_pin_intact_evidence_without_authorizing_reuse() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let mut old = sample();
    old.read_log = SealedReadLog::from_entries(&[
        DepReadEntry {
            kind: DepReadKind::SourceFile,
            key: "branch",
            value_hash: Some(hash(b"old")),
        },
        DepReadEntry {
            kind: DepReadKind::SourceFile,
            key: "obsolete tail",
            value_hash: Some(hash(b"tail")),
        },
    ])
    .unwrap();
    publish(&store, &old).unwrap();
    let mut changed = |entry: &DepReadEntry<'_>| {
        assert_eq!(entry.key, "branch");
        Some(Some(hash(b"new")))
    };
    let miss = store.lookup_k1(request(), &mut changed).unwrap();
    assert_eq!(miss.decision, ReuseDecision::RecomputedInputChanged);
    assert!(matches!(
        miss.outcome,
        ReadOutcome::Rejected(RejectionReason::UnverifiableInput)
    ));
    assert_eq!(miss.first_changed_input.as_deref(), Some("branch"));
    assert_eq!(
        store.gc_unreferenced(|_| true).unwrap().removed_generations,
        0
    );
    drop(miss);
    assert_eq!(
        store.gc_unreferenced(|_| true).unwrap().removed_generations,
        1
    );
}

#[test]
fn equal_upstream_bytes_do_not_conflict_across_ordered_lineages() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let mut parent = sample();
    publish(&store, &parent).unwrap();
    let first = lookup(&store).outcome.into_stored().unwrap();
    parent.read_log = SealedReadLog::from_entries(&[DepReadEntry {
        kind: DepReadKind::SourceFile,
        key: "$WORKSPACE/src/lib.rs",
        value_hash: Some(hash(b"mod a;\n")),
    }])
    .unwrap();
    publish(&store, &parent).unwrap();
    let mut changed = |_: &DepReadEntry<'_>| Some(Some(hash(b"mod a;\n")));
    let second = store
        .lookup_k1(request(), &mut changed)
        .unwrap()
        .outcome
        .into_stored()
        .unwrap();
    assert_ne!(first.gen_key(), second.gen_key());

    let mut child = sample();
    child.k1 = hash(b"same child plan");
    let mut current = |_: &DepReadEntry<'_>| Some(Some(hash(b"mod a;")));
    for predecessors in [
        &[&first][..],
        &[&second],
        &[&first, &second],
        &[&second, &first],
    ] {
        let plan = GenerationRequest {
            k1: child.k1,
            predecessors,
            ..request()
        };
        assert!(
            !store
                .lookup_k1(plan, &mut current)
                .unwrap()
                .outcome
                .is_stored()
        );
        child.predecessor_generations = predecessors.iter().map(|lease| lease.gen_key()).collect();
        store
            .begin_stage(plan)
            .unwrap()
            .commit(&child, || Ok(true))
            .unwrap();
        let hit = store
            .lookup_k1(plan, &mut current)
            .unwrap()
            .outcome
            .into_stored()
            .unwrap();
        assert_eq!(
            hit.manifest().predecessor_generations,
            child.predecessor_generations
        );
    }
    let keep = [second.gen_key()];
    drop((first, second));
    store
        .gc_unreferenced(|m| m.predecessor_generations != keep)
        .unwrap();
    assert_eq!(
        lookup(&store).decision,
        ReuseDecision::RecomputedInputChanged
    );
    assert_eq!(
        store.lookup_k1(request(), &mut changed).unwrap().decision,
        ReuseDecision::CacheHit
    );
}

const NAMES: &[u8] = b"symbol names";

fn stage_names(staged: &mut StagedGeneration<'_>, record: &mut GenerationManifest) {
    record.artifacts.push(StoredArtifactEntry {
        kind: ArtifactKind::Other,
        logical_path: "$TARGET/debug/names".into(),
        blob_digest: staged.stage_blob_bytes(NAMES).unwrap(),
        byte_len: NAMES.len() as u64,
        mandatory: false,
        optional_omitted: false,
    });
}

fn publish_names(store: &GenerationStore) -> GenerationManifest {
    let mut staged = stage(store);
    let mut record = sample();
    stage_names(&mut staged, &mut record);
    staged.commit(&record, || Ok(true)).unwrap();
    record
}

#[test]
fn pinned_damaged_optional_value_blocks_reuse_until_unleased_quarantine_and_repair() {
    for reason in [
        RejectionReason::MissingMandatoryFile,
        RejectionReason::CorruptDigest,
    ] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let record = publish_names(&store);
        let observer = lookup(&store).outcome.into_stored().unwrap();
        let reader = lookup(&store).outcome.into_stored().unwrap();
        let names = &record.artifacts[1];
        let path = store.blob_path(names.blob_digest);
        fs::remove_file(&path).unwrap();
        if reason == RejectionReason::CorruptDigest {
            fs::write(&path, b"broken names").unwrap();
            fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
        }
        assert_eq!(
            observer.read_optional_artifact(names),
            ReadOutcome::Rejected(reason)
        );
        let rejected = lookup(&store);
        assert!(matches!(rejected.outcome, ReadOutcome::Rejected(r) if r == reason));
        assert!(rejected.isolated_path.is_none());
        drop(observer);

        let changed = store
            .lookup_k1(request(), &mut |_: &DepReadEntry<'_>| Some(None))
            .unwrap();
        assert!(changed.comparison.is_none());
        assert!(changed.isolated_path.is_none());
        assert_eq!(
            reader.read_optional_artifact(&record.artifacts[0]),
            ReadOutcome::Stored(PAYLOAD.to_vec())
        );
        drop(reader);

        let isolated = lookup(&store);
        assert_eq!(isolated.decision, ReuseDecision::RecomputedCorruptIsolated);
        assert!(isolated.isolated_path.unwrap().is_dir());
        assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
        publish_names(&store);
        let repaired = lookup(&store).outcome.into_stored().unwrap();
        assert_eq!(repaired.gen_key(), record.generation_key());
        assert_eq!(
            repaired.read_optional_artifact(names),
            ReadOutcome::Stored(NAMES.to_vec())
        );
    }
}

#[test]
fn pinned_optional_damage_during_resolution_withholds_hits_and_comparisons() {
    for observed in [Some(hash(b"mod a;")), None] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish_names(&store);
        let result = store
            .lookup_k1(request(), &mut |_: &DepReadEntry<'_>| {
                fs::remove_file(store.blob_path(hash(NAMES))).unwrap();
                Some(observed)
            })
            .unwrap();
        assert!(matches!(
            result.outcome,
            ReadOutcome::Rejected(RejectionReason::MissingMandatoryFile)
        ));
        assert!(result.comparison.is_none());
        assert_eq!(result.decision, ReuseDecision::RecomputedCorruptIsolated);
    }
}

#[test]
fn pinned_optional_loss_during_recheck_blocks_parent_and_output_admission() {
    for parent_loses_value in [true, false] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        if parent_loses_value {
            publish_names(&store);
        } else {
            publish(&store, &sample()).unwrap();
        }
        let mut child = sample();
        let parent = lookup(&store).outcome.into_stored().unwrap();
        child.k1 = hash(b"child");
        child.predecessor_generations.push(parent.gen_key());
        let plan = GenerationRequest {
            k1: child.k1,
            predecessors: &[&parent],
            ..request()
        };
        let mut staged = store.begin_stage(plan).unwrap();
        if !parent_loses_value {
            stage_names(&mut staged, &mut child);
        }
        let missing = store.blob_path(hash(NAMES));
        let result = staged.commit_or_degrade(&child, true, || {
            fs::remove_file(&missing).unwrap();
            Ok(true)
        });
        assert!(
            matches!(result, Err(CrabinaryError::Io { source, path: Some(path), .. })
            if source.kind() == io::ErrorKind::NotFound && path == missing)
        );
        assert!(
            !store
                .manifest_path(child.k1, child.generation_key())
                .try_exists()
                .unwrap()
        );
    }
}

#[test]
fn pinned_republication_can_omit_a_damaged_optional_value_but_not_evict_a_reader() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let mut omitted = publish_names(&store);
    let reader = lookup(&store).outcome.into_stored().unwrap();
    let names = &mut omitted.artifacts[1];
    fs::remove_file(store.blob_path(names.blob_digest)).unwrap();
    names.optional_omitted = true;
    names.blob_digest = SnapshotHash::ZERO;
    names.byte_len = 0;
    assert!(
        matches!(publish(&store, &omitted), Err(CrabinaryError::Io { source, .. })
        if source.kind() == io::ErrorKind::WouldBlock)
    );
    drop(reader);
    assert!(matches!(
        publish(&store, &omitted),
        Ok(PublishOutcome::Published { .. })
    ));
    let successor = lookup(&store).outcome.into_stored().unwrap();
    assert_eq!(successor.manifest(), &omitted);
    assert_eq!(
        successor.read_optional_artifact(&omitted.artifacts[1]),
        ReadOutcome::IntentionallyOmitted
    );
    drop(successor);
    let enriched = publish_names(&store);
    assert_eq!(
        lookup(&store).outcome.into_stored().unwrap().manifest(),
        &enriched
    );
}

#[test]
fn pinned_optional_io_error_does_not_retire_a_valid_generation() {
    use std::os::fd::AsRawFd;
    use std::os::unix::net::UnixDatagram;
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let record = publish_names(&store);
    let blob = store.blob_path(hash(NAMES));
    let saved = store.root().join("saved-names");
    let root = File::open(store.root()).unwrap();
    let socket = format!("/proc/self/fd/{}/socket", root.as_raw_fd());
    let _socket = UnixDatagram::bind(&socket).unwrap();
    fs::rename(&blob, &saved).unwrap();
    fs::rename(socket, &blob).unwrap();

    let result = store.lookup_k1(request(), &mut |_: &DepReadEntry<'_>| {
        Some(Some(hash(b"mod a;")))
    });
    let retry = publish(&store, &sample());
    fs::rename(saved, &blob).unwrap();

    for error in [result.err(), retry.err()] {
        assert!(
            matches!(&error, Some(CrabinaryError::Io { source, path: Some(path), .. })
                if path == &blob && source.raw_os_error() == Some(Errno::NXIO.raw_os_error())),
            "{error:?}"
        );
    }
    let current = lookup(&store).outcome.into_stored().unwrap();
    assert_eq!(current.manifest(), &record);
    assert_eq!(
        current.read_optional_artifact(&record.artifacts[1]),
        ReadOutcome::Stored(NAMES.to_vec())
    );
}

#[test]
fn admitted_optional_outputs_accumulate_across_republication_and_gc() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let mut original = sample();
    let values = [
        ("$TARGET/debug/names", b"symbol names".as_slice()),
        ("$TARGET/debug/other", b"other names"),
    ];
    for (path, _) in values {
        original.artifacts.push(StoredArtifactEntry {
            kind: ArtifactKind::Other,
            logical_path: path.into(),
            blob_digest: SnapshotHash::ZERO,
            byte_len: 0,
            mandatory: false,
            optional_omitted: true,
        });
    }
    publish(&store, &original).unwrap();
    for (index, (_, bytes)) in values.iter().enumerate() {
        let mut incoming = original.clone();
        let entry = &mut incoming.artifacts[index + 1];
        let mut staged = stage(&store);
        entry.blob_digest = staged.stage_blob_bytes(bytes).unwrap();
        entry.byte_len = bytes.len() as u64;
        entry.optional_omitted = false;
        staged.commit(&incoming, || Ok(true)).unwrap();
        store.gc_unreferenced(|_| false).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        for (path, expected) in &values[..=index] {
            let stored = lease
                .manifest()
                .artifacts
                .iter()
                .find(|a| a.logical_path == *path)
                .unwrap();
            assert_eq!(
                lease.read_optional_artifact(stored),
                ReadOutcome::Stored(expected.to_vec())
            );
        }
    }
    let comparison = store
        .lookup_k1(request(), &mut |_: &DepReadEntry<'_>| {
            Some(Some(hash(b"changed")))
        })
        .unwrap()
        .comparison
        .unwrap();
    let mut conflicting = original;
    let mut staged = stage(&store);
    conflicting.artifacts[1].blob_digest = staged.stage_blob_bytes(b"other value").unwrap();
    conflicting.artifacts[1].byte_len = 11;
    conflicting.artifacts[1].optional_omitted = false;
    assert!(matches!(
        staged.commit(&conflicting, || Ok(true)),
        Err(CrabinaryError::CacheConflict { .. })
    ));
    assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
    store.gc_unreferenced(|_| true).unwrap();
    let mut retained = Vec::new();
    comparison
        .open_artifact(&comparison.manifest().artifacts[1])
        .unwrap()
        .read_to_end(&mut retained)
        .unwrap();
    assert_eq!(retained, values[0].1);
    assert_eq!(
        fs::read(store.blob_path(hash(b"other value"))).unwrap(),
        b"other value"
    );
}

#[test]
fn optional_admission_does_not_manufacture_a_deterministic_conflict() {
    let store = sandbox();
    let mut m = sample();
    let mut optional = m.artifacts[0].clone();
    optional.logical_path = "$TARGET/debug/names".into();
    optional.kind = ArtifactKind::Other;
    optional.mandatory = false;
    m.artifacts.push(optional);
    publish(&store, &m).unwrap();
    m.artifacts[1].blob_digest = SnapshotHash::ZERO;
    m.artifacts[1].byte_len = 0;
    m.artifacts[1].optional_omitted = true;
    assert!(matches!(
        publish(&store, &m),
        Ok(PublishOutcome::AlreadyPublished { .. })
    ));
    assert_eq!(lookup(&store).decision, ReuseDecision::CacheHit);
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn failed_materialization_preserves_the_previous_file_and_removes_only_its_own_temp() {
    let store = sandbox();
    let m = sample();
    publish(&store, &m).unwrap();
    let lease = lookup(&store).outcome.into_stored().unwrap();
    let dir = store.root().join("output");
    fs::create_dir(&dir).unwrap();
    let old = dir.join("previous");
    fs::write(&old, b"previous output").unwrap();
    let blob = store.blob_path(hash(PAYLOAD));
    fs::set_permissions(&blob, fs::Permissions::from_mode(0o644)).unwrap();
    assert!(lease.materialize_blob(&m.artifacts[0], &old).is_err());
    assert_eq!(fs::read(&old).unwrap(), b"previous output");
    fs::set_permissions(&blob, fs::Permissions::from_mode(0o444)).unwrap();
    let occupied = dir.join("directory");
    fs::create_dir(&occupied).unwrap();
    assert!(lease.materialize_blob(&m.artifacts[0], &occupied).is_err());
    assert!(GenerationStore::materialize_executable(&old, &occupied).is_err());
    assert_eq!(fs::read_dir(&dir).unwrap().count(), 2);
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn simultaneous_writers_serialize_with_gc_and_agree_or_isolate_both() {
    use std::sync::Barrier;
    for same in [false, true] {
        let store = sandbox();
        let start = Barrier::new(3);
        let write = |payload: &[u8]| {
            let mut staged = store.begin_stage(request()).unwrap();
            let mut m = sample();
            m.artifacts[0].blob_digest = staged.stage_blob_bytes(payload).unwrap();
            start.wait();
            staged.commit(&m, || Ok(true))
        };
        let (a, b) = std::thread::scope(|s| {
            let a = s.spawn(|| write(PAYLOAD));
            let b = s.spawn(|| write(if same { PAYLOAD } else { b"conflict" }));
            start.wait();
            store.gc_unreferenced(|_| false).unwrap();
            (a.join().unwrap(), b.join().unwrap())
        });
        let other = match (a, b) {
            (Ok(PublishOutcome::Published { .. }), other)
            | (other, Ok(PublishOutcome::Published { .. })) => other,
            outcomes => panic!("no single publication: {outcomes:?}"),
        };
        if same {
            assert!(matches!(other, Ok(PublishOutcome::AlreadyPublished { .. })));
            assert_eq!(lookup(&store).decision, ReuseDecision::CacheHit);
        } else {
            assert!(matches!(other, Err(CrabinaryError::CacheConflict { .. })));
            assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
            let isolated =
                fs::read_dir(store.root().join("isolated").join(hash(b"key").to_string()))
                    .unwrap()
                    .next()
                    .unwrap()
                    .unwrap()
                    .path();
            let mut digests = Vec::new();
            for name in ["existing.manifest", "incoming.manifest"] {
                let bytes = fs::read(isolated.join(name)).unwrap();
                let m = GenerationManifest::decode(&bytes).unwrap();
                digests.push(m.artifacts[0].blob_digest);
            }
            assert!(digests.contains(&hash(PAYLOAD)));
            assert!(digests.contains(&hash(b"conflict")));
            store.gc_unreferenced(|_| true).unwrap();
            for payload in [PAYLOAD, b"conflict"] {
                assert_eq!(fs::read(store.blob_path(hash(payload))).unwrap(), payload);
            }
        }
        fs::remove_dir_all(store.root()).unwrap();
    }
}

#[test]
fn a_lost_predecessor_cannot_authorize_publication_or_orphan_a_reader() {
    let store = sandbox();
    let m = sample();
    publish(&store, &m).unwrap();
    let lease = lookup(&store).outcome.into_stored().unwrap();
    let mut child = sample();
    child.k1 = hash(b"child");
    child.predecessor_generations.push(lease.gen_key());
    let request = GenerationRequest {
        k1: child.k1,
        predecessors: &[&lease],
        ..request()
    };
    let staged = store.begin_stage(request).unwrap();
    fs::remove_file(store.manifest_path(m.k1, lease.gen_key())).unwrap();
    let result = staged.commit(&child, || Ok(true));
    let _gc = store.gc_unreferenced(|_| true);
    assert!(result.is_err(), "lost predecessor accepted: {result:?}");
    assert_eq!(
        lease.read_optional_artifact(&m.artifacts[0]),
        ReadOutcome::Stored(PAYLOAD.to_vec())
    );
    fs::remove_dir_all(store.root()).unwrap();
}

fn caller_can_execute(path: &Path) -> bool {
    let status = std::process::Command::new("/usr/bin/test")
        .arg("-x")
        .arg(path)
        .status()
        .unwrap();
    assert!(matches!(status.code(), Some(0 | 1)), "test -x: {status}");
    status.success()
}

#[test]
fn third_same_path_executable_matches_effective_access_without_replacement() {
    let store = sandbox();
    let path = store.root().join("program");
    fs::write(&path, PAYLOAD).unwrap();
    let original = File::open(&path).unwrap();
    let before = original.metadata().unwrap();
    let outcomes = [0o700, 0o100, 0o644, 0o641, 0o655].map(|mode| {
        original
            .set_permissions(fs::Permissions::from_mode(mode))
            .unwrap();
        let allowed = caller_can_execute(&path);
        let ready = GenerationStore::materialize_executable(&path, &path).is_ok();
        let after = fs::symlink_metadata(&path).unwrap();
        assert_eq!((after.dev(), after.ino()), (before.dev(), before.ino()));
        assert_eq!(after.mode() & 0o7777, mode);
        (mode, allowed, ready)
    });
    assert_eq!(fs::read(&path).unwrap(), PAYLOAD);
    fs::remove_dir_all(store.root()).unwrap();
    for (mode, allowed, ready) in outcomes {
        assert_eq!(ready, allowed, "owner mode {mode:04o}");
    }
}

#[test]
fn third_same_path_executable_rejects_links_directories_and_absent_outputs() {
    let store = sandbox();
    let link = store.root().join("link");
    let absent = store.root().join("absent");
    std::os::unix::fs::symlink("/usr/bin/test", &link).unwrap();
    assert!(caller_can_execute(&link));
    assert!(caller_can_execute(store.root()));
    for path in [link.as_path(), store.root(), absent.as_path()] {
        assert!(GenerationStore::materialize_executable(path, path).is_err());
    }
    assert_eq!(fs::read_link(link).unwrap(), Path::new("/usr/bin/test"));
    assert!(!absent.try_exists().unwrap());
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn third_distinct_executable_copy_needs_no_source_execute_permission() {
    let store = sandbox();
    let src = store.root().join("source");
    let dst = store.root().join("installed");
    fs::write(&src, PAYLOAD).unwrap();
    for mode in [0o444, 0o644] {
        fs::set_permissions(&src, fs::Permissions::from_mode(mode)).unwrap();
        assert!(!caller_can_execute(&src));
        GenerationStore::materialize_executable(&src, &dst).unwrap();
        let source = fs::symlink_metadata(&src).unwrap();
        let installed = fs::symlink_metadata(&dst).unwrap();
        assert_eq!(source.mode() & 0o7777, mode);
        assert_ne!(source.ino(), installed.ino());
        assert!(installed.is_file() && caller_can_execute(&dst));
        assert_eq!(fs::read(&dst).unwrap(), PAYLOAD);
    }
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn missing_executable_cannot_succeed_as_its_own_replacement() {
    let store = sandbox();
    let dst = store.root().join("never-built");
    assert!(GenerationStore::materialize_executable(&dst, &dst).is_err());
    fs::remove_dir_all(store.root()).unwrap();
}

#[test]
fn all_collection_positions_between_two_writers_obey_reader_and_rollback_rules() {
    for readers in 0..=2 {
        for collect in 0..=2 {
            for (payload, current) in [(PAYLOAD, true), (b"conflict", true), (b"conflict", false)] {
                check_schedule(readers, collect, payload, current);
            }
        }
    }
}

fn check_schedule(readers: usize, collect: usize, payload: &[u8], current: bool) {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |path| fs::remove_dir_all(path).unwrap());
    let first = stage(&store);
    let mut second = store.begin_stage(request()).unwrap();
    let mut other = sample();
    other.artifacts[0].blob_digest = second.stage_blob_bytes(payload).unwrap();
    if collect == 0 {
        store.gc_unreferenced(|_| true).unwrap();
    }
    first.commit(&sample(), || Ok(true)).unwrap();
    let leases: Vec<_> = (0..readers)
        .map(|_| lookup(&store).outcome.into_stored().unwrap())
        .collect();
    if collect == 1 {
        store.gc_unreferenced(|_| true).unwrap();
    }
    let result = second.commit(&other, || Ok(current));
    let removed = collect == 1 && readers == 0;
    let conflict = current && !removed && payload != PAYLOAD;
    let visible = match (current, removed, payload == PAYLOAD) {
        (false, _, _) => {
            assert_eq!(result.unwrap(), PublishOutcome::InputMutatedNotPublished);
            (!removed).then_some(PAYLOAD)
        }
        (true, true, _) => {
            assert!(matches!(result, Ok(PublishOutcome::Published { .. })));
            Some(payload)
        }
        (true, false, false) => {
            assert!(
                matches!(result, Err(CrabinaryError::CacheConflict { .. })),
                "readers={readers}, collect={collect}, result={result:?}"
            );
            None
        }
        (true, false, true) => {
            if readers == 0 {
                assert!(matches!(
                    result,
                    Ok(PublishOutcome::AlreadyPublished { .. })
                ));
            } else {
                assert!(
                    matches!(result, Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::WouldBlock)
                );
            }
            Some(PAYLOAD)
        }
    };
    if collect == 2 {
        store.gc_unreferenced(|_| true).unwrap();
    }
    let expected = if collect == 2 && readers == 0 {
        None
    } else {
        visible
    };
    let actual = lookup(&store)
        .outcome
        .into_stored()
        .map(|lease| lease.read_optional_artifact(&lease.manifest().artifacts[0]));
    assert_eq!(
        actual,
        expected.map(|bytes| ReadOutcome::Stored(bytes.to_vec()))
    );
    for lease in leases {
        if conflict {
            let mut child = sample();
            child.k1 = hash(b"dependent");
            child.predecessor_generations.push(lease.gen_key());
            let child_plan = GenerationRequest {
                k1: child.k1,
                predecessors: &[&lease],
                ..request()
            };
            let child_result =
                store
                    .begin_stage(child_plan)
                    .unwrap()
                    .commit_or_degrade(&child, true, || Ok(true));
            assert!(
                matches!(child_result, Err(CrabinaryError::InvalidInput { .. })),
                "{child_result:?}"
            );
            store.gc_unreferenced(|_| true).unwrap();
        }
        assert_eq!(
            lease.read_optional_artifact(&sample().artifacts[0]),
            ReadOutcome::Stored(PAYLOAD.to_vec())
        );
    }
    if conflict {
        store.gc_unreferenced(|_| true).unwrap();
        assert_eq!(lookup(&store).decision, ReuseDecision::RecomputedCacheMiss);
        assert_conflict_evidence(&store, other, payload);
    }
}

fn assert_conflict_evidence(store: &GenerationStore, other: GenerationManifest, payload: &[u8]) {
    let isolated = fs::read_dir(store.root().join("isolated").join(other.k1.to_string()))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    for (name, expected, bytes) in [
        ("existing.manifest", sample(), PAYLOAD),
        ("incoming.manifest", other, payload),
    ] {
        let record = GenerationManifest::decode(&fs::read(isolated.join(name)).unwrap()).unwrap();
        assert_eq!(record, expected);
        assert_eq!(
            fs::read(store.blob_path(record.artifacts[0].blob_digest)).unwrap(),
            bytes
        );
    }
}
