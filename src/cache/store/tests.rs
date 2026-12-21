use super::files::EXEC_MODE;
use super::*;
use crate::adapter::{
    CodegenPath, ConfigId, DepReadEntry, DepReadKind, DevPolicyVersion, I09Summary, I10Summary,
    PassMask, SealedReadLog,
};
use crate::cache::manifest::{MANIFEST_FORMAT_VERSION, StoredArtifactEntry};
use std::os::unix::fs::PermissionsExt;

fn request(
    k1: SnapshotHash,
    unit_id: UnitId,
    required_outputs: &'static [(ArtifactKind, &'static str)],
) -> GenerationRequest<'static> {
    GenerationRequest {
        k1,
        unit_id,
        config_id: ConfigId(SnapshotHash::hash_bytes(b"cfg")),
        tool_version: "crabinary-0.1.0-rustc-1.100.1",
        codegen_path: CodegenPath::DevPolicy {
            version: DevPolicyVersion::V1,
            passes: PassMask::ALL,
        },
        required_outputs,
        predecessors: &[],
    }
}

fn absent_log() -> SealedReadLog {
    SealedReadLog::from_entries(&[DepReadEntry {
        kind: DepReadKind::AbsentFile,
        key: "$WORKSPACE/src/absent.rs",
        value_hash: None,
    }])
    .unwrap()
}

struct EmptyResolver;

impl DepReadResolver for EmptyResolver {
    fn resolve(&mut self, _entry: &DepReadEntry<'_>) -> Option<Option<SnapshotHash>> {
        Some(None)
    }
}

fn unique_test_dir(tag: &str) -> PathBuf {
    let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
    let dir = env::temp_dir().join(format!(
        "crabinary-cache-test-{tag}-{}-{seq}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    dir
}

fn build_sample_manifest(
    k1: SnapshotHash,
    unit_id: UnitId,
    read_log: SealedReadLog,
    artifacts: Vec<StoredArtifactEntry>,
    predecessors: Vec<SnapshotHash>,
) -> GenerationManifest {
    GenerationManifest {
        format_version: MANIFEST_FORMAT_VERSION,
        tool_version: "crabinary-0.1.0-rustc-1.100.1".to_owned(),
        k1,
        unit_id,
        config_id: ConfigId(SnapshotHash::hash_bytes(b"cfg")),
        codegen_path: CodegenPath::DevPolicy {
            version: DevPolicyVersion::V1,
            passes: PassMask::ALL,
        },
        read_log,
        i09: I09Summary::default(),
        i10: I10Summary::default(),
        predecessor_generations: predecessors,
        artifacts,
        completion_ok: true,
    }
}

#[test]
fn divergent_candidates_reuse_read_storage_without_overwriting_comparison_evidence() {
    let store = GenerationStore::open(unique_test_dir("borrow-reads")).unwrap();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let k1 = SnapshotHash::hash_bytes(b"two logs");
    let unit = UnitId(SnapshotHash::hash_bytes(b"unit"));
    let plan = request(k1, unit, &[(ArtifactKind::Rmeta, "$TARGET/lib.rmeta")]);
    let mut records = ["a", "b"].map(|name| {
        let mut stage = store.begin_stage(plan).unwrap();
        let blob = stage.stage_blob_bytes(name.as_bytes()).unwrap();
        let log = SealedReadLog::from_entries(&[
            DepReadEntry {
                kind: DepReadKind::SourceFile,
                key: name,
                value_hash: Some(blob),
            },
            DepReadEntry {
                kind: DepReadKind::AbsentFile,
                key: &name.repeat(64 * 1024),
                value_hash: None,
            },
        ])
        .unwrap();
        let record = build_sample_manifest(
            k1,
            unit,
            log,
            vec![StoredArtifactEntry {
                kind: ArtifactKind::Rmeta,
                logical_path: "$TARGET/lib.rmeta".to_owned(),
                blob_digest: blob,
                byte_len: 1,
                mandatory: true,
                optional_omitted: false,
            }],
            vec![],
        );
        stage.commit(&record, || Ok(true)).unwrap();
        record
    });
    records.sort_by_key(GenerationManifest::generation_key);
    let mut seen = Vec::new();
    let miss = store
        .lookup_k1(plan, &mut |entry: &DepReadEntry<'_>| {
            assert_eq!(entry.kind, DepReadKind::SourceFile);
            assert_eq!(
                entry.value_hash,
                Some(SnapshotHash::hash_bytes(entry.key.as_bytes()))
            );
            seen.push((entry.key.to_owned(), entry.key.as_ptr().addr()));
            Some(None)
        })
        .unwrap();
    assert_eq!(miss.decision, ReuseDecision::RecomputedInputChanged);
    assert_eq!(seen.len(), 2);
    assert_ne!(seen[0].0, seen[1].0);
    assert_eq!(
        seen[0].1, seen[1].1,
        "equal-size logs must reuse the same scratch span"
    );
    assert_eq!(
        miss.first_changed_input.as_deref(),
        Some(seen[0].0.as_str())
    );
    assert_eq!(miss.comparison.unwrap().manifest(), &records[0]);
}

/// `GenerationStore::open` enforces `0700`, publishes `0444` blobs atomically, and `hard_link`s into `target/`.

#[test]
fn store_publish_lookup_and_hard_link_materialization() {
    let root = unique_test_dir("publish-hardlink");
    let store_root = root.join("store");
    let target_dir = root.join("target");
    let store = GenerationStore::open(store_root.clone()).unwrap();

    let store_mode = fs::symlink_metadata(&store_root).unwrap().mode() & 0o777;
    assert_eq!(store_mode, 0o700);

    let k1 = SnapshotHash::hash_bytes(b"k1-unit-alpha");
    let unit = UnitId(SnapshotHash::hash_bytes(b"unit-alpha"));
    let expected = request(
        k1,
        unit,
        &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/libalpha.rmeta")],
    );
    assert_eq!(
        store
            .lookup_k1(expected, &mut EmptyResolver)
            .unwrap()
            .decision,
        ReuseDecision::RecomputedCacheMiss
    );

    let mut aborted_stage = store.begin_stage(expected).unwrap();
    let _ = aborted_stage.stage_blob_bytes(b"uncommitted").unwrap();
    let aborted_dir = aborted_stage.staging_dir.clone();
    assert!(aborted_dir.exists());
    drop(aborted_stage);
    assert!(!aborted_dir.exists());

    let mut stage = store.begin_stage(expected).unwrap();
    let rmeta_bytes = b"rust-metadata-blob";
    let dwo_bytes = b"split-dwarf-blob";
    let rmeta_digest = stage.stage_blob_bytes(rmeta_bytes).unwrap();
    let dwo_digest = stage.stage_blob_bytes(dwo_bytes).unwrap();

    let src_hash = SnapshotHash::hash_bytes(b"pub fn f() {}");
    let log = SealedReadLog::from_entries(&[DepReadEntry {
        kind: DepReadKind::SourceFile,
        key: "$WORKSPACE/src/lib.rs",
        value_hash: Some(src_hash),
    }])
    .unwrap();

    let manifest = build_sample_manifest(
        k1,
        unit,
        log,
        vec![
            StoredArtifactEntry {
                kind: ArtifactKind::Rmeta,
                logical_path: "$TARGET/debug/deps/libalpha.rmeta".to_owned(),
                blob_digest: rmeta_digest,
                byte_len: rmeta_bytes.len() as u64,
                mandatory: true,
                optional_omitted: false,
            },
            StoredArtifactEntry {
                kind: ArtifactKind::Dwo,
                logical_path: "$TARGET/debug/deps/libalpha.dwo".to_owned(),
                blob_digest: dwo_digest,
                byte_len: dwo_bytes.len() as u64,
                mandatory: true,
                optional_omitted: false,
            },
        ],
        vec![],
    );

    let outcome = stage.commit(&manifest, || Ok(true)).unwrap();
    assert!(matches!(outcome, PublishOutcome::Published { .. }));

    let blob_meta = fs::symlink_metadata(store.blob_path(rmeta_digest)).unwrap();
    assert_eq!(blob_meta.mode() & 0o777, 0o444);

    assert_eq!(
        store
            .lookup_k1(expected, &mut EmptyResolver)
            .unwrap()
            .decision,
        ReuseDecision::RecomputedInputChanged
    );

    let mut resolver = |entry: &DepReadEntry<'_>| {
        if entry.key == "$WORKSPACE/src/lib.rs" {
            Some(Some(src_hash))
        } else {
            None
        }
    };
    let lookup_res = store.lookup_k1(expected, &mut resolver).unwrap();
    assert_eq!(lookup_res.decision, ReuseDecision::CacheHit);
    let lease = lookup_res.outcome.into_stored().unwrap();

    let dst_rmeta = target_dir.join("debug/deps/libalpha.rmeta");
    let mat = lease
        .materialize_blob(&manifest.artifacts[0], &dst_rmeta)
        .unwrap();
    assert_eq!(mat, MaterializeMethod::HardLink);
    let link_meta = fs::symlink_metadata(&dst_rmeta).unwrap();
    assert_eq!(link_meta.dev(), blob_meta.dev());
    assert_eq!(link_meta.ino(), blob_meta.ino());

    let _ = fs::remove_dir_all(&root);
}

#[test]
fn executable_installation_is_independent_of_the_source_inode() {
    let root = unique_test_dir("executable");
    fs::create_dir_all(&root).unwrap();
    let target_dir = root.join("target");

    let exe_src = root.join("compiled_bin");
    fs::write(&exe_src, b"\x7fELF-bin").unwrap();
    let exe_dst = target_dir.join("debug/mybin");
    GenerationStore::materialize_executable(&exe_src, &exe_dst).unwrap();
    let exe_meta = fs::symlink_metadata(&exe_dst).unwrap();
    assert_eq!(exe_meta.mode() & 0o777, EXEC_MODE);
    assert_ne!(
        exe_meta.ino(),
        fs::symlink_metadata(&exe_src).unwrap().ino()
    );

    fs::remove_dir_all(root).unwrap();
}

/// mid-build disk mutation prevents publishing generation as current (`4.2.6`).

#[test]
fn fault_injection_mid_build_input_mutation_withholds_publication() {
    let root = unique_test_dir("fault-mid-build");
    let store = GenerationStore::open(root.join("store")).unwrap();
    let unit = UnitId(SnapshotHash::hash_bytes(b"unit-mut"));
    let k1_mut = SnapshotHash::hash_bytes(b"k1-mid-build-mut");
    let mut stage_mut = store
        .begin_stage(request(
            k1_mut,
            unit,
            &[(ArtifactKind::Object, "$TARGET/debug/deps/a.o")],
        ))
        .unwrap();
    let b1 = stage_mut.stage_blob_bytes(b"obj-1").unwrap();
    let manifest_mut = build_sample_manifest(
        k1_mut,
        unit,
        absent_log(),
        vec![StoredArtifactEntry {
            kind: ArtifactKind::Object,
            logical_path: "$TARGET/debug/deps/a.o".to_owned(),
            blob_digest: b1,
            byte_len: 5,
            mandatory: true,
            optional_omitted: false,
        }],
        Vec::new(),
    );
    let res_mut = stage_mut.commit(&manifest_mut, || Ok(false)).unwrap();
    assert_eq!(res_mut, PublishOutcome::InputMutatedNotPublished);
    let mut no_deps = EmptyResolver;
    assert_eq!(
        store
            .lookup_k1(
                request(
                    k1_mut,
                    unit,
                    &[(ArtifactKind::Object, "$TARGET/debug/deps/a.o")]
                ),
                &mut no_deps
            )
            .unwrap()
            .decision,
        ReuseDecision::RecomputedCacheMiss
    );
    let _ = fs::remove_dir_all(&root);
}

/// missing mandatory `.dwo` and corrupted `0444` blobs are rejected and isolated (`I10`, `6.3`).

#[test]
fn fault_injection_missing_dwo_and_corrupt_blob_isolate_generation() {
    let root = unique_test_dir("fault-corrupt");
    let store = GenerationStore::open(root.join("store")).unwrap();
    let unit = UnitId(SnapshotHash::hash_bytes(b"unit-corrupt"));
    let mut no_deps = EmptyResolver;

    let k1_dwo = SnapshotHash::hash_bytes(b"k1-missing-dwo");
    let mut stage_dwo = store
        .begin_stage(request(
            k1_dwo,
            unit,
            &[(ArtifactKind::Object, "$TARGET/debug/deps/u.o")],
        ))
        .unwrap();
    let obj_d = stage_dwo.stage_blob_bytes(b"obj-bytes").unwrap();
    let dwo_d = stage_dwo.stage_blob_bytes(b"dwo-bytes").unwrap();
    let manifest_dwo = build_sample_manifest(
        k1_dwo,
        unit,
        absent_log(),
        vec![
            StoredArtifactEntry {
                kind: ArtifactKind::Object,
                logical_path: "$TARGET/debug/deps/u.o".to_owned(),
                blob_digest: obj_d,
                byte_len: 9,
                mandatory: true,
                optional_omitted: false,
            },
            StoredArtifactEntry {
                kind: ArtifactKind::Dwo,
                logical_path: "$TARGET/debug/deps/u.dwo".to_owned(),
                blob_digest: dwo_d,
                byte_len: 9,
                mandatory: true,
                optional_omitted: false,
            },
        ],
        Vec::new(),
    );
    stage_dwo.commit(&manifest_dwo, || Ok(true)).unwrap();
    let dwo_path = store.blob_path(dwo_d);
    fs::set_permissions(&dwo_path, fs::Permissions::from_mode(0o644)).unwrap();
    fs::remove_file(&dwo_path).unwrap();

    let missing_res = store
        .lookup_k1(
            request(
                k1_dwo,
                unit,
                &[(ArtifactKind::Object, "$TARGET/debug/deps/u.o")],
            ),
            &mut no_deps,
        )
        .unwrap();
    assert_eq!(
        missing_res.decision,
        ReuseDecision::RecomputedCorruptIsolated
    );
    assert!(matches!(
        missing_res.outcome,
        ReadOutcome::Rejected(RejectionReason::MissingMandatoryFile)
    ));
    assert!(missing_res.isolated_path.is_some());

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn tampered_readonly_blob_is_rejected_even_at_the_original_length() {
    let root = unique_test_dir("corrupt-content");
    let store = GenerationStore::open(root.join("store")).unwrap();
    let unit = UnitId(SnapshotHash::hash_bytes(b"unit-corrupt"));
    let mut no_deps = EmptyResolver;

    let k1_corrupt = SnapshotHash::hash_bytes(b"k1-corrupt-blob");
    let mut stage_corrupt = store
        .begin_stage(request(
            k1_corrupt,
            unit,
            &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/c.rmeta")],
        ))
        .unwrap();
    let c_digest = stage_corrupt.stage_blob_bytes(b"clean-blob").unwrap();
    let manifest_corrupt = build_sample_manifest(
        k1_corrupt,
        unit,
        absent_log(),
        vec![StoredArtifactEntry {
            kind: ArtifactKind::Rmeta,
            logical_path: "$TARGET/debug/deps/c.rmeta".to_owned(),
            blob_digest: c_digest,
            byte_len: 10,
            mandatory: true,
            optional_omitted: false,
        }],
        Vec::new(),
    );
    stage_corrupt
        .commit(&manifest_corrupt, || Ok(true))
        .unwrap();
    let c_path = store.blob_path(c_digest);
    fs::set_permissions(&c_path, fs::Permissions::from_mode(0o644)).unwrap();
    fs::write(&c_path, b"dirty-blob").unwrap();
    fs::set_permissions(&c_path, fs::Permissions::from_mode(0o444)).unwrap();

    let corrupt_res = store
        .lookup_k1(
            request(
                k1_corrupt,
                unit,
                &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/c.rmeta")],
            ),
            &mut no_deps,
        )
        .unwrap();
    assert_eq!(
        corrupt_res.decision,
        ReuseDecision::RecomputedCorruptIsolated
    );
    assert!(matches!(
        corrupt_res.outcome,
        ReadOutcome::Rejected(RejectionReason::CorruptDigest)
    ));
    let _ = fs::remove_dir_all(&root);
}

/// concurrent-writer `EEXIST` conflict isolates both bundles, and unwritable store degrades only when target outputs succeeded (`6.3`).

#[test]
fn fault_injection_concurrent_conflict_and_unwritable_degradation() {
    let root = unique_test_dir("fault-conflict-enospc");
    let store = GenerationStore::open(root.join("store")).unwrap();
    let unit = UnitId(SnapshotHash::hash_bytes(b"unit-conflict"));

    let k1_conflict = SnapshotHash::hash_bytes(b"k1-conflict");
    let mut s_a = store
        .begin_stage(request(
            k1_conflict,
            unit,
            &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/conf.rmeta")],
        ))
        .unwrap();
    let d_a = s_a.stage_blob_bytes(b"output-writer-A").unwrap();
    let m_a = build_sample_manifest(
        k1_conflict,
        unit,
        absent_log(),
        vec![StoredArtifactEntry {
            kind: ArtifactKind::Rmeta,
            logical_path: "$TARGET/debug/deps/conf.rmeta".to_owned(),
            blob_digest: d_a,
            byte_len: 15,
            mandatory: true,
            optional_omitted: false,
        }],
        Vec::new(),
    );
    s_a.commit(&m_a, || Ok(true)).unwrap();

    let mut s_b_same = store
        .begin_stage(request(
            k1_conflict,
            unit,
            &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/conf.rmeta")],
        ))
        .unwrap();
    let _ = s_b_same.stage_blob_bytes(b"output-writer-A").unwrap();
    let same_res = s_b_same.commit(&m_a, || Ok(true)).unwrap();
    assert!(matches!(same_res, PublishOutcome::AlreadyPublished { .. }));

    let mut s_b_diff = store
        .begin_stage(request(
            k1_conflict,
            unit,
            &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/conf.rmeta")],
        ))
        .unwrap();
    let d_b = s_b_diff.stage_blob_bytes(b"output-writer-B").unwrap();
    let m_b = build_sample_manifest(
        k1_conflict,
        unit,
        absent_log(),
        vec![StoredArtifactEntry {
            kind: ArtifactKind::Rmeta,
            logical_path: "$TARGET/debug/deps/conf.rmeta".to_owned(),
            blob_digest: d_b,
            byte_len: 15,
            mandatory: true,
            optional_omitted: false,
        }],
        Vec::new(),
    );
    let conflict_err = s_b_diff.commit(&m_b, || Ok(true));
    assert!(matches!(
        conflict_err,
        Err(CrabinaryError::CacheConflict { .. })
    ));
    let iso_conflict_root = store.root().join("isolated").join(k1_conflict.to_string());
    assert!(fs::read_dir(&iso_conflict_root).unwrap().count() >= 1);

    fs::remove_dir_all(root).unwrap();
}

#[test]
fn cache_writes_degrade_only_with_complete_requested_outputs() {
    let root = unique_test_dir("degrade");
    let store = GenerationStore::open(root.join("store")).unwrap();
    let unit = UnitId(SnapshotHash::hash_bytes(b"unit-conflict"));

    let k1_degrade = SnapshotHash::hash_bytes(b"k1-enospc");
    let mut s_deg = store
        .begin_stage(request(
            k1_degrade,
            unit,
            &[(ArtifactKind::Object, "$TARGET/debug/deps/deg.o")],
        ))
        .unwrap();
    let d_deg = s_deg.stage_blob_bytes(b"deg").unwrap();
    let m_deg = build_sample_manifest(
        k1_degrade,
        unit,
        absent_log(),
        vec![StoredArtifactEntry {
            kind: ArtifactKind::Object,
            logical_path: "$TARGET/debug/deps/deg.o".to_owned(),
            blob_digest: d_deg,
            byte_len: 3,
            mandatory: true,
            optional_omitted: false,
        }],
        Vec::new(),
    );
    let gen_dir_deg = store.generation_dir(k1_degrade);
    ensure_private_dir(&gen_dir_deg).unwrap();
    fs::set_permissions(&gen_dir_deg, fs::Permissions::from_mode(0o500)).unwrap();
    let degraded = s_deg.commit_or_degrade(&m_deg, true, || Ok(true)).unwrap();
    assert!(matches!(
        degraded,
        CachePublishStatus::DegradedWarning { .. }
    ));

    let mut s_fail = store
        .begin_stage(request(
            k1_degrade,
            unit,
            &[(ArtifactKind::Object, "$TARGET/debug/deps/deg.o")],
        ))
        .unwrap();
    let _ = s_fail.stage_blob_bytes(b"deg").unwrap();
    let failed = s_fail.commit_or_degrade(&m_deg, false, || Ok(true));
    assert!(matches!(failed, Err(CrabinaryError::Io { .. })));
    fs::set_permissions(&gen_dir_deg, fs::Permissions::from_mode(0o700)).unwrap();

    let _ = fs::remove_dir_all(&root);
}

/// `gc_unreferenced` skips active `flock`-leased generations and retains all reachable blobs.

#[test]
fn exhaustive_fsm_gc_respects_reader_leases_and_sweeps_unreachable_blobs() {
    let root = unique_test_dir("gc-leases");
    let store = GenerationStore::open(root.join("store")).unwrap();
    let unit = UnitId(SnapshotHash::hash_bytes(b"unit-gc"));

    let k1_live = SnapshotHash::hash_bytes(b"k1-live");
    let k1_obs = SnapshotHash::hash_bytes(b"k1-obsolete");

    let mut s_live = store
        .begin_stage(request(
            k1_live,
            unit,
            &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/shared.rmeta")],
        ))
        .unwrap();
    let b_shared = s_live.stage_blob_bytes(b"shared-blob").unwrap();
    let m_live = build_sample_manifest(
        k1_live,
        unit,
        absent_log(),
        vec![StoredArtifactEntry {
            kind: ArtifactKind::Rmeta,
            logical_path: "$TARGET/debug/deps/shared.rmeta".to_owned(),
            blob_digest: b_shared,
            byte_len: 11,
            mandatory: true,
            optional_omitted: false,
        }],
        Vec::new(),
    );
    s_live.commit(&m_live, || Ok(true)).unwrap();

    let mut s_obs = store
        .begin_stage(request(
            k1_obs,
            unit,
            &[(ArtifactKind::Object, "$TARGET/debug/deps/obs.o")],
        ))
        .unwrap();
    let b_obs = s_obs.stage_blob_bytes(b"obsolete-only-blob").unwrap();
    let m_obs = build_sample_manifest(
        k1_obs,
        unit,
        absent_log(),
        vec![
            StoredArtifactEntry {
                kind: ArtifactKind::Rmeta,
                logical_path: "$TARGET/debug/deps/shared.rmeta".to_owned(),
                blob_digest: b_shared,
                byte_len: 11,
                mandatory: true,
                optional_omitted: false,
            },
            StoredArtifactEntry {
                kind: ArtifactKind::Object,
                logical_path: "$TARGET/debug/deps/obs.o".to_owned(),
                blob_digest: b_obs,
                byte_len: 18,
                mandatory: true,
                optional_omitted: false,
            },
        ],
        Vec::new(),
    );
    s_obs.commit(&m_obs, || Ok(true)).unwrap();

    let mut no_deps = EmptyResolver;
    let leased = store
        .lookup_k1(
            request(
                k1_obs,
                unit,
                &[(ArtifactKind::Object, "$TARGET/debug/deps/obs.o")],
            ),
            &mut no_deps,
        )
        .unwrap();
    assert_eq!(leased.decision, ReuseDecision::CacheHit);
    let lease = leased.outcome.into_stored().unwrap();

    let rep_locked = store.gc_unreferenced(|m| m.k1 == k1_obs).unwrap();
    assert_eq!(rep_locked.skipped_active_generations, 1);
    assert_eq!(rep_locked.removed_generations, 0);
    assert_eq!(rep_locked.removed_blobs, 0);
    assert!(store.blob_path(b_obs).exists());
    assert!(store.blob_path(b_shared).exists());

    drop(lease);

    let rep_unlocked = store.gc_unreferenced(|m| m.k1 == k1_obs).unwrap();
    assert_eq!(rep_unlocked.skipped_active_generations, 0);
    assert_eq!(rep_unlocked.removed_generations, 1);
    assert_eq!(rep_unlocked.removed_blobs, 1);
    assert_eq!(rep_unlocked.retained_blobs, 1);
    assert_eq!(rep_unlocked.freed_bytes, 18);
    assert!(!store.blob_path(b_obs).exists());
    assert!(store.blob_path(b_shared).exists());

    let _ = fs::remove_dir_all(&root);
}

/// `resolve_store_dir_from` enforces `CRABINARY_STORE_DIR` -> `XDG_CACHE_HOME` -> `HOME` precedence and `0700` permissions.

#[test]
fn store_dir_resolution_precedence_and_policy_ledger_persistence() {
    let root = unique_test_dir("dir-precedence");
    let explicit = root.join("explicit");
    let xdg = root.join("xdg");
    let home = root.join("home");

    let resolved_explicit = resolve_store_dir_from(
        Some(explicit.as_os_str().to_owned()),
        Some(xdg.as_os_str().to_owned()),
        Some(home.as_os_str().to_owned()),
    )
    .unwrap();
    assert_eq!(resolved_explicit, explicit);
    assert_eq!(
        fs::symlink_metadata(&resolved_explicit).unwrap().mode() & 0o777,
        0o700
    );

    let resolved_xdg = resolve_store_dir_from(
        None,
        Some(xdg.as_os_str().to_owned()),
        Some(home.as_os_str().to_owned()),
    )
    .unwrap();
    assert_eq!(resolved_xdg, xdg.join("crabinary").join("store"));

    let resolved_home =
        resolve_store_dir_from(None, None, Some(home.as_os_str().to_owned())).unwrap();
    assert_eq!(
        resolved_home,
        home.join(".cache").join("crabinary").join("store")
    );

    assert!(matches!(
        resolve_store_dir_from(None, None, None),
        Err(CrabinaryError::InvalidInput { .. })
    ));

    let store = GenerationStore::open(resolved_explicit).unwrap();
    let mut ledger = store.load_policy_ledger().unwrap();
    let key = SnapshotHash::hash_bytes(b"q1");
    assert_eq!(ledger.observe_request(key), 0);
    store.save_policy_ledger(&ledger).unwrap();
    let reloaded = store.load_policy_ledger().unwrap();
    assert_eq!(reloaded.seen_count(key), 1);

    let _ = fs::remove_dir_all(&root);
}

/// `stage_artifact_file` accepts immutable artifacts, rejects executables, and `read_optional_artifact` distinguishes omitted values.

#[test]
fn stage_artifact_file_and_optional_artifact_outcomes() {
    let root = unique_test_dir("stage-file-opt");
    let store = GenerationStore::open(root.join("store")).unwrap();
    let k1 = SnapshotHash::hash_bytes(b"k1-stage-file");
    let src_rlib = root.join("libdemo.rlib");
    fs::write(&src_rlib, b"rlib-archive-payload").unwrap();

    let mut stage = store
        .begin_stage(request(
            k1,
            UnitId(SnapshotHash::hash_bytes(b"u-opt")),
            &[(ArtifactKind::Rlib, "$TARGET/debug/deps/libdemo.rlib")],
        ))
        .unwrap();
    assert!(matches!(
        stage.stage_artifact_file(ArtifactKind::Executable, &src_rlib),
        Err(CrabinaryError::InvalidInput { .. })
    ));
    let (digest, len) = stage
        .stage_artifact_file(ArtifactKind::Rlib, &src_rlib)
        .unwrap();
    assert_eq!(len, 20);

    let omitted_entry = StoredArtifactEntry {
        kind: ArtifactKind::Other,
        logical_path: "$TARGET/debug/deps/opt.sym".to_owned(),
        blob_digest: SnapshotHash::ZERO,
        byte_len: 0,
        mandatory: false,
        optional_omitted: true,
    };
    let stored_entry = StoredArtifactEntry {
        kind: ArtifactKind::Rlib,
        logical_path: "$TARGET/debug/deps/libdemo.rlib".to_owned(),
        blob_digest: digest,
        byte_len: len,
        mandatory: true,
        optional_omitted: false,
    };
    let manifest = build_sample_manifest(
        k1,
        UnitId(SnapshotHash::hash_bytes(b"u-opt")),
        absent_log(),
        vec![stored_entry.clone(), omitted_entry.clone()],
        Vec::new(),
    );
    stage.commit(&manifest, || Ok(true)).unwrap();

    let lease = store
        .lookup_k1(
            request(
                k1,
                UnitId(SnapshotHash::hash_bytes(b"u-opt")),
                &[(ArtifactKind::Rlib, "$TARGET/debug/deps/libdemo.rlib")],
            ),
            &mut EmptyResolver,
        )
        .unwrap()
        .outcome
        .into_stored()
        .unwrap();
    assert_eq!(
        lease.read_optional_artifact(&omitted_entry),
        ReadOutcome::IntentionallyOmitted
    );
    assert_eq!(
        lease.read_optional_artifact(&stored_entry),
        ReadOutcome::Stored(b"rlib-archive-payload".to_vec())
    );

    let missing_entry = StoredArtifactEntry {
        kind: ArtifactKind::Other,
        logical_path: "$TARGET/debug/deps/missing.sym".to_owned(),
        blob_digest: SnapshotHash::hash_bytes(b"absent-blob"),
        byte_len: 5,
        mandatory: false,
        optional_omitted: false,
    };
    assert_eq!(
        lease.read_optional_artifact(&missing_entry),
        ReadOutcome::Rejected(RejectionReason::MissingMandatoryFile)
    );

    let _ = fs::remove_dir_all(&root);
}

/// exhaustive state machine transitions match `models/generation_publication.tla` invariants.

#[test]
fn exhaustive_fsm_matches_generation_publication_tla_invariants() {
    let root = unique_test_dir("fsm-gp");
    let store = GenerationStore::open(root.join("store")).unwrap();
    let unit = UnitId(SnapshotHash::hash_bytes(b"u-fsm"));

    for (mutated, conflict) in [(false, false), (true, false), (false, true)] {
        let k1 = SnapshotHash::hash_bytes(format!("k1-{mutated}-{conflict}").as_bytes());
        let mut st1 = store
            .begin_stage(request(
                k1,
                unit,
                &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/fsm.rmeta")],
            ))
            .unwrap();
        let b1 = st1.stage_blob_bytes(b"writer-1-out").unwrap();
        let m1 = build_sample_manifest(
            k1,
            unit,
            absent_log(),
            vec![StoredArtifactEntry {
                kind: ArtifactKind::Rmeta,
                logical_path: "$TARGET/debug/deps/fsm.rmeta".to_owned(),
                blob_digest: b1,
                byte_len: 12,
                mandatory: true,
                optional_omitted: false,
            }],
            Vec::new(),
        );
        let out1 = st1.commit(&m1, || Ok(!mutated)).unwrap();
        if mutated {
            assert_eq!(out1, PublishOutcome::InputMutatedNotPublished);
            continue;
        }
        assert!(matches!(out1, PublishOutcome::Published { .. }));

        let mut no_deps = EmptyResolver;
        let lease = store
            .lookup_k1(
                request(
                    k1,
                    unit,
                    &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/fsm.rmeta")],
                ),
                &mut no_deps,
            )
            .unwrap()
            .outcome
            .into_stored()
            .unwrap();
        let gc_during_read = store.gc_unreferenced(|m| m.k1 == k1).unwrap();
        assert_eq!(gc_during_read.skipped_active_generations, 1);
        drop(lease);

        if conflict {
            let mut st2 = store
                .begin_stage(request(
                    k1,
                    unit,
                    &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/fsm.rmeta")],
                ))
                .unwrap();
            let b2 = st2.stage_blob_bytes(b"writer-2-diff").unwrap();
            let m2 = build_sample_manifest(
                k1,
                unit,
                absent_log(),
                vec![StoredArtifactEntry {
                    kind: ArtifactKind::Rmeta,
                    logical_path: "$TARGET/debug/deps/fsm.rmeta".to_owned(),
                    blob_digest: b2,
                    byte_len: 13,
                    mandatory: true,
                    optional_omitted: false,
                }],
                Vec::new(),
            );
            assert!(matches!(
                st2.commit(&m2, || Ok(true)),
                Err(CrabinaryError::CacheConflict { .. })
            ));
            assert_eq!(
                store
                    .lookup_k1(
                        request(
                            k1,
                            unit,
                            &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/fsm.rmeta")]
                        ),
                        &mut no_deps
                    )
                    .unwrap()
                    .decision,
                ReuseDecision::RecomputedCacheMiss
            );
        } else {
            let gc_after = store.gc_unreferenced(|m| m.k1 == k1).unwrap();
            assert_eq!(gc_after.removed_generations, 1);
        }
    }

    let _ = fs::remove_dir_all(&root);
}

/// incomplete generations, symlinked blobs, changed disk inputs, and direct copies fail/work as specified.

#[test]
fn store_rejects_incomplete_symlinks_and_mismatched_snapshot_lookup() {
    let root = unique_test_dir("edge-cases");
    let store_root = root.join("store");
    let store = GenerationStore::open(store_root.clone()).unwrap();
    assert_eq!(store.root(), store_root.as_path());

    let k1 = SnapshotHash::hash_bytes(b"k1-edge");
    let unit = UnitId(SnapshotHash::hash_bytes(b"u-edge"));
    let expected = request(
        k1,
        unit,
        &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/edge.rmeta")],
    );

    let mut st = store
        .begin_stage(request(
            k1,
            unit,
            &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/edge.rmeta")],
        ))
        .unwrap();
    let b1 = st.stage_blob_bytes(b"payload").unwrap();
    let mut m = build_sample_manifest(
        k1,
        unit,
        absent_log(),
        vec![StoredArtifactEntry {
            kind: ArtifactKind::Rmeta,
            logical_path: "$TARGET/debug/deps/edge.rmeta".to_owned(),
            blob_digest: b1,
            byte_len: 7,
            mandatory: true,
            optional_omitted: false,
        }],
        vec![],
    );
    m.completion_ok = false;
    assert!(matches!(
        st.commit(&m, || Ok(true)),
        Err(CrabinaryError::InvalidInput { .. })
    ));

    let mut st2 = store
        .begin_stage(request(
            k1,
            unit,
            &[(ArtifactKind::Rmeta, "$TARGET/debug/deps/edge.rmeta")],
        ))
        .unwrap();
    let _ = st2.stage_blob_bytes(b"payload").unwrap();
    m.completion_ok = true;
    st2.commit(&m, || Ok(true)).unwrap();

    assert_eq!(
        store
            .lookup_k1(expected, &mut |_: &DepReadEntry<'_>| Some(Some(
                SnapshotHash::hash_bytes(b"appeared")
            )))
            .unwrap()
            .decision,
        ReuseDecision::RecomputedInputChanged
    );

    let copy_dst = root.join("copied/edge.rmeta");
    fs::create_dir_all(copy_dst.parent().unwrap()).unwrap();
    GenerationStore::materialize_executable(&store.blob_path(b1), &copy_dst).unwrap();
    assert_eq!(fs::read(&copy_dst).unwrap(), b"payload");

    let blob_path = store.blob_path(b1);
    let decoy = root.join("decoy");
    fs::write(&decoy, b"payload").unwrap();
    fs::set_permissions(&blob_path, fs::Permissions::from_mode(0o644)).unwrap();
    fs::remove_file(&blob_path).unwrap();
    std::os::unix::fs::symlink(&decoy, &blob_path).unwrap();
    assert_eq!(
        store
            .lookup_k1(expected, &mut EmptyResolver)
            .unwrap()
            .decision,
        ReuseDecision::RecomputedCorruptIsolated
    );

    let _ = fs::remove_dir_all(&root);
}
