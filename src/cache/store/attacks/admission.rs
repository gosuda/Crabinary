use super::super::publication::EnrichmentRecovery;
use super::*;

fn child<'a>(parents: &'a [&'a GenerationLease]) -> (GenerationRequest<'a>, GenerationManifest) {
    let mut manifest = sample();
    manifest.k1 = hash(b"child");
    manifest.artifacts[0].blob_digest = hash(b"children");
    manifest.predecessor_generations = parents.iter().map(|lease| lease.gen_key()).collect();
    let plan = GenerationRequest {
        k1: manifest.k1,
        predecessors: parents,
        ..request()
    };
    (plan, manifest)
}

fn publish_child(
    store: &GenerationStore,
    plan: GenerationRequest<'_>,
    record: &GenerationManifest,
) {
    let mut stage = store.begin_stage(plan).unwrap();
    stage.stage_blob_bytes(b"children").unwrap();
    stage.commit(record, || Ok(true)).unwrap();
}

fn substitute(store: &GenerationStore, record: &GenerationManifest, fault: &str) {
    let key = record.generation_key();
    let path = store.manifest_path(record.k1, key);
    let rewrite = |bytes: &[u8]| {
        fs::set_permissions(&path, fs::Permissions::from_mode(0o644)).unwrap();
        fs::write(&path, bytes).unwrap();
        fs::set_permissions(&path, fs::Permissions::from_mode(0o444)).unwrap();
    };
    match fault {
        "missing" => fs::remove_file(path).unwrap(),
        "damaged" => rewrite(b"damaged"),
        "same-key" => {
            let mut other = record.clone();
            other.artifacts[0].blob_digest = hash(b"alternate");
            other.artifacts[0].byte_len = 9;
            let blob = store.blob_path(hash(b"alternate"));
            ensure_private_dir(blob.parent().unwrap()).unwrap();
            write_synced_readonly_file(&blob, b"alternate").unwrap();
            rewrite(&other.to_bytes().unwrap());
        }
        "same-bytes" => {
            fs::rename(&path, store.root().join("prior")).unwrap();
            write_synced_readonly_file(&path, &record.to_bytes().unwrap()).unwrap();
        }
        "lock" => {
            let lock = store.lock_path(record.k1, key);
            fs::rename(&lock, store.root().join("prior-lock")).unwrap();
            fs::write(&lock, []).unwrap();
            fs::set_permissions(lock, fs::Permissions::from_mode(0o600)).unwrap();
        }
        "artifact" => fs::remove_file(store.blob_path(record.artifacts[0].blob_digest)).unwrap(),
        _ => unreachable!(),
    }
}

#[test]
fn resolver_cannot_substitute_the_selected_publication_or_its_parents() {
    let mut admitted = Vec::new();
    for fault in [
        "missing",
        "damaged",
        "same-key",
        "same-bytes",
        "lock",
        "artifact",
    ] {
        for (parent, matching) in [(true, true), (true, false), (false, true), (false, false)] {
            let store = sandbox();
            let _cleanup =
                std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
            publish(&store, &sample()).unwrap();
            let lease = lookup(&store).outcome.into_stored().unwrap();
            let parents = [&lease];
            let (plan, record) = child(&parents);
            publish_child(&store, plan, &record);
            let selected = if parent { lease.manifest() } else { &record };
            let result = store
                .lookup_k1(plan, &mut |entry: &DepReadEntry<'_>| {
                    substitute(&store, selected, fault);
                    Some(if matching { entry.value_hash } else { None })
                })
                .unwrap();
            if result.outcome.is_stored() || result.comparison.is_some() {
                admitted.push((fault, parent, matching));
            }
            if !parent || fault != "artifact" {
                assert_eq!(
                    lease.read_optional_artifact(&sample().artifacts[0]),
                    ReadOutcome::Stored(PAYLOAD.to_vec())
                );
            }
        }
    }
    assert!(
        admitted.is_empty(),
        "granted (fault, parent, matched): {admitted:?}"
    );
}

#[test]
fn comparison_must_survive_later_resolvers_including_early_parent_rejection() {
    let mut granted = Vec::new();
    for fault in ["retire", "artifact", "same-key", "lock", "parent"] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        let parents = [&lease];
        let (plan, mut record) = child(&parents);
        let mut records = Vec::new();
        for input in [b"first", b"other", b"third"] {
            record.read_log = SealedReadLog::from_entries(&[DepReadEntry {
                key: "$WORKSPACE/source",
                kind: DepReadKind::SourceFile,
                value_hash: Some(hash(input)),
            }])
            .unwrap();
            publish_child(&store, plan, &record);
            records.push(record.clone());
        }
        records.sort_by_key(GenerationManifest::generation_key);
        let mut damaged = false;
        let miss = store
            .lookup_k1(plan, &mut |entry: &DepReadEntry<'_>| {
                if entry.value_hash == records[1].read_log.iter().next().unwrap().value_hash {
                    damaged = true;
                    let first = &records[0];
                    match fault {
                        "retire" => {
                            let mut stage = store.begin_stage(plan).unwrap();
                            let mut different = first.clone();
                            different.artifacts[0].blob_digest =
                                stage.stage_blob_bytes(b"conflict").unwrap();
                            assert!(matches!(
                                stage.commit(&different, || Ok(true)),
                                Err(CrabinaryError::CacheConflict { .. })
                            ));
                        }
                        "parent" => substitute(&store, lease.manifest(), "missing"),
                        _ => substitute(&store, first, fault),
                    }
                }
                Some(None)
            })
            .unwrap();
        assert!(damaged);
        assert!(!miss.outcome.is_stored());
        if miss.comparison.is_some()
            || miss.first_changed_input.is_some()
            || miss.decision == ReuseDecision::RecomputedInputChanged
        {
            granted.push(fault);
        }
    }
    assert!(granted.is_empty(), "stale proof returned after {granted:?}");
}

#[test]
fn recheck_cannot_invalidate_a_parent_or_promoted_output_and_still_commit() {
    let mut granted = Vec::new();
    for fault in [
        "missing",
        "damaged",
        "same-key",
        "same-bytes",
        "lock",
        "artifact",
        "child-blob",
        "child-lock",
    ] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        let parents = [&lease];
        let (plan, record) = child(&parents);
        let mut stage = store.begin_stage(plan).unwrap();
        stage.stage_blob_bytes(b"children").unwrap();
        let result = stage.commit_or_degrade(&record, true, || {
            match fault {
                "child-blob" => substitute(&store, &record, "artifact"),
                "child-lock" => substitute(&store, &record, "lock"),
                _ => substitute(&store, lease.manifest(), fault),
            }
            Ok(true)
        });
        let rejected = match fault {
            "artifact" | "child-blob" => {
                matches!(result, Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound)
            }
            _ => matches!(result, Err(CrabinaryError::InvalidInput { .. })),
        };
        if !rejected
            || store
                .manifest_path(record.k1, record.generation_key())
                .exists()
        {
            granted.push(fault);
        }
    }
    assert!(
        granted.is_empty(),
        "not rejected before installation: {granted:?}"
    );
}

#[test]
fn verification_io_is_not_silently_reclassified_as_a_cache_miss() {
    for parent in [true, false] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        let parents = [&lease];
        let (plan, record) = child(&parents);
        publish_child(&store, plan, &record);
        let changed = if parent { lease.manifest() } else { &record };
        let blob = store.blob_path(changed.artifacts[0].blob_digest);
        fs::set_permissions(&blob, fs::Permissions::from_mode(0o000)).unwrap();
        let result = store.lookup_k1(plan, &mut |entry: &DepReadEntry<'_>| Some(entry.value_hash));
        assert!(
            matches!(&result, Err(CrabinaryError::Io {source, path: Some(path), ..}) if source.kind() == io::ErrorKind::PermissionDenied && path == &blob),
            "{result:?}"
        );
    }
}

#[derive(Clone, Copy)]
enum Interruption {
    SealSync,
    Archived,
}

fn disagreement(store: &GenerationStore, interruption: Interruption) -> PathBuf {
    let mut staged = store.begin_stage(request()).unwrap();
    let mut other = sample();
    other.artifacts[0].blob_digest = staged.stage_blob_bytes(b"conflict").unwrap();
    let plan = store.generation_dir(other.k1);
    let result = staged.commit_or_degrade(&other, true, || {
        if matches!(interruption, Interruption::SealSync) {
            fs::set_permissions(&plan, fs::Permissions::from_mode(0o300)).unwrap();
        }
        Ok(true)
    });
    let dir = if matches!(interruption, Interruption::SealSync) {
        fs::set_permissions(&plan, fs::Permissions::from_mode(0o700)).unwrap();
        assert!(
            matches!(result, Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::PermissionDenied)
        );
        plan
    } else {
        assert!(matches!(result, Err(CrabinaryError::CacheConflict { .. })));
        store.root().join("isolated").join(other.k1.to_string())
    };
    fs::read_dir(dir)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| path.is_dir())
        .unwrap()
}

#[test]
fn neither_conflict_inode_can_be_reinstalled_as_a_successor_before_or_after_archival() {
    let mut failures = Vec::new();
    let mut unrepaired = Vec::new();
    let sides = ["existing.manifest", "incoming.manifest", "fresh"];
    for (interruption, side) in [Interruption::SealSync, Interruption::Archived]
        .into_iter()
        .flat_map(|phase| sides.map(|side| (phase, side)))
    {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let record = sample();
        publish(&store, &record).unwrap();
        let pair = disagreement(&store, interruption);
        let archived = matches!(interruption, Interruption::Archived);
        if archived {
            publish(&store, &record).unwrap();
        }
        let live = store.manifest_path(record.k1, record.generation_key());
        fs::remove_file(&live).unwrap();
        let fresh = side == "fresh";
        if fresh {
            fs::copy(pair.join("incoming.manifest"), &live).unwrap();
        } else {
            fs::hard_link(pair.join(side), &live).unwrap();
        }

        for step in 0..=2 {
            if step != 0 {
                store.gc_unreferenced(|_| false).unwrap();
            }
            let hit = lookup(&store).outcome.is_stored();
            let miss = store
                .lookup_k1(request(), &mut |_: &DepReadEntry<'_>| Some(None))
                .unwrap();
            if hit != fresh
                || miss.comparison.is_some() != fresh
                || miss.first_changed_input.is_some() != fresh
            {
                failures.push((archived, side, step, hit, miss.comparison.is_some()));
            }
        }
        if !fresh
            && (!matches!(
                publish(&store, &record),
                Ok(PublishOutcome::Published { .. })
            ) || lookup(&store).decision != ReuseDecision::CacheHit)
        {
            unrepaired.push((archived, side));
        }
    }
    assert!(
        failures.is_empty(),
        "wrong admission (archived, side, step, hit, comparison): {failures:?}"
    );
    assert!(unrepaired.is_empty(), "failed retirement: {unrepaired:?}");
}

fn descendant(
    store: &GenerationStore,
    name: &[u8],
    parents: &[&GenerationLease],
) -> GenerationLease {
    let (mut plan, mut record) = child(parents);
    record.k1 = hash(name);
    plan.k1 = record.k1;
    let mut stage = store.begin_stage(plan).unwrap();
    record.artifacts[0].blob_digest = stage.stage_blob_bytes(name).unwrap();
    record.artifacts[0].byte_len = name.len().try_into().unwrap();
    stage.commit(&record, || Ok(true)).unwrap();
    store
        .lookup_k1(plan, &mut |entry: &DepReadEntry<'_>| Some(entry.value_hash))
        .unwrap()
        .outcome
        .into_stored()
        .unwrap()
}

#[test]
fn an_untraceable_ancestor_blocks_sweeping_only_until_the_last_reference_is_released() {
    for fault in ["missing", "damaged"] {
        check_ancestor_release(fault, 0);
    }
}

#[test]
fn contract_same_key_substitution_cannot_release_a_referenced_publication() {
    for prior_collections in 0..=1 {
        check_ancestor_release("same-key", prior_collections);
    }
}

#[test]
fn contract_ambiguous_output_identity_does_not_hide_unrelated_obsolete_manifests() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let original = sample();
    publish(&store, &original).unwrap();
    let base = lookup(&store).outcome.into_stored().unwrap();
    let leaf = descendant(&store, b"retained", &[&base]);
    let obsolete = descendant(&store, b"obsolete", &[&base]);
    let path = store.manifest_path(obsolete.manifest().k1, obsolete.gen_key());
    drop((base, obsolete));
    substitute(&store, &original, "same-key");
    for removed in [1, 0] {
        let report = store.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.removed_generations, removed);
        assert!(!path.try_exists().unwrap());
        assert_eq!(fs::read(store.blob_path(hash(PAYLOAD))).unwrap(), PAYLOAD);
    }
    drop(leaf);
    assert_eq!(store.gc_unreferenced(|_| true).unwrap().retained_blobs, 0);
}

#[test]
fn boundary_direct_reader_of_a_substituted_ancestor_does_not_pin_obsolete_manifests() {
    for replace_lock in [false, true] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let original = sample();
        publish(&store, &original).unwrap();
        let base = lookup(&store).outcome.into_stored().unwrap();
        let leaf = descendant(&store, b"retained", &[&base]);
        let obsolete = descendant(&store, b"obsolete", &[&base]);
        let path = store.manifest_path(obsolete.manifest().k1, obsolete.gen_key());
        let ancestor = store.manifest_path(original.k1, base.gen_key());
        let retained = store.manifest_path(leaf.manifest().k1, leaf.gen_key());
        drop(obsolete);
        substitute(&store, &original, "same-key");
        if replace_lock {
            substitute(&store, &original, "lock");
        }

        for removed in [1, 0] {
            let report = store.gc_unreferenced(|_| true).unwrap();
            assert_eq!(report.removed_generations, removed);
            assert!(!path.try_exists().unwrap());
            assert_eq!(report.removed_blobs, 0);
            assert!(ancestor.try_exists().unwrap() && retained.try_exists().unwrap());
            assert_eq!(
                base.read_optional_artifact(&original.artifacts[0]),
                ReadOutcome::Stored(PAYLOAD.to_vec())
            );
            assert_eq!(
                leaf.read_optional_artifact(&leaf.manifest().artifacts[0]),
                ReadOutcome::Stored(b"retained".to_vec())
            );
        }

        drop(base);
        for _ in 0..2 {
            let report = store.gc_unreferenced(|_| true).unwrap();
            assert_eq!((report.removed_generations, report.removed_blobs), (0, 0));
            assert!(ancestor.try_exists().unwrap() && retained.try_exists().unwrap());
            for bytes in [PAYLOAD, b"alternate", b"retained"] {
                assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
            }
        }
        drop(leaf);
        let report = store.gc_unreferenced(|_| true).unwrap();
        assert_eq!((report.removed_generations, report.retained_blobs), (2, 0));
        assert!(!ancestor.try_exists().unwrap() && !retained.try_exists().unwrap());
        for bytes in [PAYLOAD, b"alternate", b"retained", b"obsolete"] {
            assert!(!store.blob_path(hash(bytes)).try_exists().unwrap());
        }
    }
}

fn check_ancestor_release(fault: &str, prior_collections: usize) {
    let mut lost = Vec::new();
    for (middle, leased) in [(false, false), (false, true), (true, false), (true, true)] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let base = lookup(&store).outcome.into_stored().unwrap();
        let parent = descendant(&store, b"middle", &[&base]);
        let leaf = descendant(&store, b"leaf", &[&parent]);
        let broken = if middle {
            parent.manifest()
        } else {
            base.manifest()
        }
        .clone();
        drop((base, parent));
        let held = leased.then_some(leaf);
        let collector = GenerationStore::open(store.root().to_owned()).unwrap();
        let obsolete = |m: &GenerationManifest| leased || m.k1 != hash(b"leaf");
        for _ in 0..prior_collections {
            assert_eq!(
                collector.gc_unreferenced(obsolete).unwrap().removed_blobs,
                0
            );
        }
        substitute(&store, &broken, fault);
        for step in 1..=2 {
            let report = collector.gc_unreferenced(obsolete).unwrap();
            if report.removed_generations != 0
                || report.removed_blobs != 0
                || fs::read(store.blob_path(hash(PAYLOAD))).as_deref().ok() != Some(PAYLOAD)
                || fs::read(store.blob_path(hash(b"middle"))).as_deref().ok()
                    != Some(b"middle".as_slice())
            {
                lost.push((fault, middle, leased, step));
            }
        }
        drop(held);
        assert_eq!(
            collector.gc_unreferenced(|_| true).unwrap().retained_blobs,
            0
        );
        for bytes in [PAYLOAD, b"middle", b"leaf", b"alternate"] {
            assert!(!store.blob_path(hash(bytes)).exists());
        }
    }
    assert!(
        lost.is_empty(),
        "swept live ancestry (fault, middle, leased, step): {lost:?}"
    );
}

#[test]
fn archived_conflicts_cannot_stand_in_for_a_missing_live_predecessor() {
    for alias in [None, Some("existing.manifest"), Some("incoming.manifest")] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let mut successor = sample();
        publish(&store, &successor).unwrap();
        let original = lookup(&store).outcome.into_stored().unwrap();
        let key = original.gen_key();
        let pair = disagreement(&store, Interruption::Archived);
        drop(original);

        let mut staged = stage(&store);
        successor.artifacts.push(StoredArtifactEntry {
            kind: ArtifactKind::Other,
            logical_path: "$TARGET/debug/symbols".into(),
            blob_digest: staged.stage_blob_bytes(b"names").unwrap(),
            byte_len: 5,
            mandatory: false,
            optional_omitted: false,
        });
        staged.commit(&successor, || Ok(true)).unwrap();
        let parent = lookup(&store).outcome.into_stored().unwrap();
        assert_eq!(parent.gen_key(), key);
        assert_eq!(parent.manifest(), &successor);
        let leaf = descendant(&store, b"leaf", &[&parent]);
        drop(parent);
        let path = store.manifest_path(successor.k1, key);
        fs::remove_file(&path).unwrap();
        if let Some(side) = alias {
            fs::hard_link(pair.join(side), &path).unwrap();
        }

        let extra = store.blob_path(hash(b"names"));
        for _ in 0..2 {
            store.gc_unreferenced(|_| true).unwrap();
            assert_eq!(fs::read(&extra).unwrap(), b"names");
            assert!(!path.try_exists().unwrap());
        }
        drop(leaf);
        store.gc_unreferenced(|_| true).unwrap();
        assert!(!extra.try_exists().unwrap());
        for bytes in [PAYLOAD, b"conflict"] {
            assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
        }
    }
}

fn successor_with_companion(store: &GenerationStore) -> GenerationLease {
    disagreement(store, Interruption::Archived);
    let mut record = sample();

    let mut staged = stage(store);
    record.artifacts.push(StoredArtifactEntry {
        kind: ArtifactKind::Other,
        logical_path: "$TARGET/debug/symbols".into(),
        blob_digest: staged.stage_blob_bytes(b"names").unwrap(),
        byte_len: 5,
        mandatory: false,
        optional_omitted: false,
    });
    staged.commit(&record, || Ok(true)).unwrap();
    let successor = lookup(store).outcome.into_stored().unwrap();
    assert_eq!(successor.gen_key(), sample().generation_key());
    assert_eq!(successor.manifest(), &record);
    successor
}

fn disputed_child(store: &GenerationStore, parent: &GenerationLease) -> GenerationLease {
    let parents = [parent];
    let (plan, mut record) = child(&parents);
    publish_child(store, plan, &record);
    let held = store
        .lookup_k1(plan, &mut |entry: &DepReadEntry<'_>| Some(entry.value_hash))
        .unwrap()
        .outcome
        .into_stored()
        .unwrap();
    let mut staged = store.begin_stage(plan).unwrap();
    record.artifacts[0].blob_digest = staged.stage_blob_bytes(b"diverged").unwrap();
    assert!(matches!(
        staged.commit(&record, || Ok(true)),
        Err(CrabinaryError::CacheConflict { .. })
    ));
    assert!(
        !store
            .manifest_path(record.k1, held.gen_key())
            .try_exists()
            .unwrap()
    );
    held
}

#[test]
fn pinned_archived_child_keeps_missing_successor_bytes_until_lineage_repair() {
    for (parent_first, read_original) in
        [(true, false), (false, false), (true, true), (false, true)]
    {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let original = read_original.then(|| lookup(&store).outcome.into_stored().unwrap());
        let parent = successor_with_companion(&store);
        drop(original);
        let successor = parent.manifest().clone();
        let child = disputed_child(&store, &parent);
        let (first, last) = if parent_first {
            (parent, child)
        } else {
            (child, parent)
        };
        drop(first);
        if read_original {
            store.gc_unreferenced(|_| true).unwrap();
        }
        drop(last);
        if read_original {
            store.gc_unreferenced(|_| true).unwrap();
        }
        substitute(&store, &successor, "missing");
        let obsolete = descendant(&store, b"obsolete", &[]);
        let path = store.manifest_path(obsolete.manifest().k1, obsolete.gen_key());
        drop(obsolete);

        let collector = GenerationStore::open(store.root().to_owned()).unwrap();
        for _ in 0..2 {
            collector.gc_unreferenced(|_| true).unwrap();
            assert_eq!(fs::read(store.blob_path(hash(b"names"))).unwrap(), b"names");
            assert!(!path.try_exists().unwrap());
        }
        publish(&store, &successor).unwrap();
        for _ in 0..2 {
            collector.gc_unreferenced(|_| true).unwrap();
            assert!(!store.blob_path(hash(b"obsolete")).try_exists().unwrap());
            let restored = lookup(&store).outcome.into_stored().unwrap();
            assert_eq!(
                restored.read_optional_artifact(&successor.artifacts[1]),
                ReadOutcome::Stored(b"names".to_vec())
            );
        }
        for bytes in [PAYLOAD, b"conflict", b"children", b"diverged"] {
            assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
        }
    }
}

fn archived_child_parent(store: &GenerationStore) -> GenerationManifest {
    publish(store, &sample()).unwrap();
    let first = successor_with_companion(store);
    drop(disputed_child(store, &first));
    first.manifest().clone()
}

fn interrupted_enrichment(
    store: &GenerationStore,
    mut enriched: GenerationManifest,
) -> GenerationManifest {
    let mut staged = stage(store);
    stage_names(&mut staged, &mut enriched);
    interrupt_staged_enrichment(store, staged, enriched)
}

fn interrupt_staged_enrichment(
    store: &GenerationStore,
    staged: StagedGeneration<'_>,
    enriched: GenerationManifest,
) -> GenerationManifest {
    let live = store.manifest_path(enriched.k1, enriched.generation_key());
    let bytes = enriched.to_bytes().unwrap();
    let blocked = live.with_extension(format!("{}.lease", hash(&bytes)));
    fs::create_dir(&blocked).unwrap();
    let result = staged.commit(&enriched, || Ok(true));
    assert!(matches!(result, Err(CrabinaryError::Io { .. })));
    assert_eq!(fs::read(live).unwrap(), bytes);
    fs::remove_dir(blocked).unwrap();
    drop(descendant(store, b"obsolete", &[]));
    enriched
}

#[test]
fn admission_journal_rejects_substituted_successors_before_resolving_reads() {
    let mut failures = Vec::new();
    for (fault, matching) in [
        ("same-key", true),
        ("same-key", false),
        ("same-bytes", true),
        ("same-bytes", false),
    ] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        drop(lookup(&store).outcome.into_stored().unwrap());
        let enriched = interrupted_enrichment(&store, sample());
        let healthy = lookup(&store).outcome.into_stored().unwrap();
        assert_eq!(healthy.manifest(), &enriched);
        assert_eq!(
            healthy.read_optional_artifact(&enriched.artifacts[0]),
            ReadOutcome::Stored(PAYLOAD.to_vec())
        );
        drop(healthy);

        let live = store.manifest_path(enriched.k1, enriched.generation_key());
        let journal = live.with_extension("enrich");
        substitute(&store, &enriched, fault);
        let evidence = snapshot_journal(&journal);
        let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
        let mut resolved = false;
        let result = reopened.lookup_k1(request(), &mut |entry: &DepReadEntry<'_>| {
            resolved = true;
            Some(if matching { entry.value_hash } else { None })
        });
        let (hit, comparison) = match result {
            Ok(found) => (found.outcome.is_stored(), found.comparison.is_some()),
            Err(CrabinaryError::CacheCorrupt { .. }) => (false, false),
            Err(error) => panic!("{error:?}"),
        };
        assert_eq!(snapshot_journal(&journal), evidence);
        if resolved || hit || comparison {
            failures.push((fault, matching, resolved, hit, comparison));
        }
    }
    assert!(
        failures.is_empty(),
        "unsafe (fault, matched, resolved, hit, comparison): {failures:?}"
    );
}

#[test]
fn journal_requires_published_evidence_for_an_optional_omission() {
    let mut failures = Vec::new();
    for (published, matching) in [(false, true), (false, false), (true, true), (true, false)] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let omitted = if published {
            pending_optional_pair(&store, &[NAMES]).1
        } else {
            let original = sample();
            publish(&store, &original).unwrap();
            drop(lookup(&store).outcome.into_stored().unwrap());
            let mut enriched = interrupted_enrichment(&store, original);
            let intact = lookup(&store).outcome.into_stored().unwrap();
            assert_eq!(intact.manifest(), &enriched);
            assert_eq!(
                intact.read_optional_artifact(&enriched.artifacts[1]),
                ReadOutcome::Stored(NAMES.to_vec())
            );
            drop(intact);

            let names = &mut enriched.artifacts[1];
            fs::remove_file(store.blob_path(names.blob_digest)).unwrap();
            names.optional_omitted = true;
            names.blob_digest = SnapshotHash::ZERO;
            names.byte_len = 0;
            enriched
        };
        substitute(&store, &omitted, "same-bytes");
        let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
        let mut resolved = false;
        let result = reopened.lookup_k1(request(), &mut |entry: &DepReadEntry<'_>| {
            resolved = true;
            Some(if matching { entry.value_hash } else { None })
        });
        let (hit, comparison) = match result {
            Ok(found) => (found.outcome.is_stored(), found.comparison.is_some()),
            Err(CrabinaryError::CacheCorrupt { .. }) => (false, false),
            Err(error) => panic!("{error:?}"),
        };
        if resolved || hit || comparison {
            failures.push((published, matching, resolved, hit, comparison));
        }
    }
    assert!(
        failures.is_empty(),
        "unsafe (published, matched, resolved, hit, comparison): {failures:?}"
    );
}

#[test]
fn admission_journal_rechecks_pinned_parent_after_resolving_child_reads() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    publish(&store, &sample()).unwrap();
    drop(lookup(&store).outcome.into_stored().unwrap());
    let enriched = interrupted_enrichment(&store, sample());
    let parent = lookup(&store).outcome.into_stored().unwrap();
    let parents = [&parent];
    let (plan, record) = child(&parents);
    publish_child(&store, plan, &record);

    let live = store.manifest_path(enriched.k1, enriched.generation_key());
    let inode = fs::metadata(&live).unwrap().ino();
    let bytes = enriched.to_bytes().unwrap();
    let journal = live.with_extension("enrich");
    let evidence = snapshot_journal(&journal);
    let (name, _) = evidence.iter().find(|(_, data)| *data == bytes).unwrap();
    let successor = journal.join(name);
    let forged = journal.join(hash(b"unrelated").to_string());
    let mut admitted = Vec::new();
    for matching in [true, false] {
        let result = store.lookup_k1(plan, &mut |entry: &DepReadEntry<'_>| {
            fs::rename(&successor, &forged).unwrap();
            Some(if matching { entry.value_hash } else { None })
        });
        assert_eq!(fs::metadata(&live).unwrap().ino(), inode);
        assert_eq!(fs::read(&live).unwrap(), bytes);
        fs::rename(&forged, &successor).unwrap();
        assert_eq!(snapshot_journal(&journal), evidence);
        match result {
            Ok(found) => {
                if found.outcome.is_stored() || found.comparison.is_some() {
                    admitted.push(matching);
                }
            }
            Err(CrabinaryError::CacheCorrupt { .. }) => {}
            Err(error) => panic!("{error:?}"),
        }
        let restored = lookup(&store).outcome.into_stored().unwrap();
        assert_eq!(restored.manifest(), &enriched);
        let child = store
            .lookup_k1(plan, &mut |entry: &DepReadEntry<'_>| Some(entry.value_hash))
            .unwrap()
            .outcome
            .into_stored()
            .unwrap();
        assert_eq!(
            child.read_optional_artifact(&record.artifacts[0]),
            ReadOutcome::Stored(b"children".to_vec())
        );
    }
    assert!(admitted.is_empty(), "granted (matched): {admitted:?}");
}

#[test]
fn third_exact_retry_retires_only_the_interrupted_enrichments_predecessor() {
    for missing in [true, false] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let mut parent = archived_child_parent(&store);
        if missing {
            substitute(&store, &parent, "missing");
            let mut replacement = stage(&store);
            parent.artifacts[1].blob_digest = replacement.stage_blob_bytes(b"other").unwrap();
            replacement.commit(&parent, || Ok(true)).unwrap();
            drop(lookup(&store).outcome.into_stored().unwrap());
        }
        let enriched = interrupted_enrichment(&store, parent);
        let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
        for _ in 0..2 {
            assert!(matches!(
                publish(&reopened, &enriched),
                Ok(PublishOutcome::AlreadyPublished { .. })
            ));
            reopened.gc_unreferenced(|_| true).unwrap();
            for bytes in [
                PAYLOAD,
                b"names",
                NAMES,
                b"conflict",
                b"children",
                b"diverged",
            ] {
                assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
            }
            let restored = lookup(&reopened).outcome.into_stored().unwrap();
            assert_eq!(restored.manifest(), &enriched);
            assert_eq!(
                store.blob_path(hash(b"obsolete")).try_exists().unwrap(),
                missing
            );
        }
    }
}

#[test]
fn third_recovery_requires_the_installed_successor_even_after_partial_transfer() {
    for prior_missing in [false, true] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let parent = archived_child_parent(&store);
        let live = store.manifest_path(parent.k1, parent.generation_key());
        let old = live.with_extension(format!("{}.lease", hash(&parent.to_bytes().unwrap())));
        let enriched = interrupted_enrichment(&store, parent);
        let obsolete = store.blob_path(hash(b"obsolete"));
        if prior_missing {
            fs::remove_file(old).unwrap();
        }
        substitute(&store, &enriched, "same-bytes");
        for _ in 0..2 {
            assert!(matches!(
                store.gc_unreferenced(|_| true),
                Err(CrabinaryError::CacheCorrupt { .. })
                    | Ok(GcReport {
                        removed_blobs: 0,
                        ..
                    })
            ));
            assert_eq!(fs::read(&obsolete).unwrap(), b"obsolete");
        }
        fs::rename(store.root().join("prior"), live).unwrap();
        for _ in 0..2 {
            store.gc_unreferenced(|_| true).unwrap();
            assert!(!obsolete.try_exists().unwrap());
            for bytes in [
                PAYLOAD,
                b"names",
                NAMES,
                b"conflict",
                b"children",
                b"diverged",
            ] {
                assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
            }
        }
    }
}

#[test]
fn third_quarantined_enrichment_accepts_exact_repair_and_releases_unrelated_blobs() {
    for collect_first in [false, true] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let enriched = interrupted_enrichment(&store, archived_child_parent(&store));
        fs::remove_file(store.blob_path(hash(NAMES))).unwrap();
        assert!(lookup(&store).isolated_path.is_some());
        let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
        let obsolete = store.blob_path(hash(b"obsolete"));
        if collect_first {
            let report = reopened.gc_unreferenced(|_| true).unwrap();
            assert_eq!(report.removed_generations, 1);
            assert_eq!(fs::read(&obsolete).unwrap(), b"obsolete");
            assert_eq!(fs::read(store.blob_path(hash(b"names"))).unwrap(), b"names");
        }
        let mut staged = stage(&reopened);
        staged.stage_blob_bytes(NAMES).unwrap();
        assert!(matches!(
            staged.commit(&enriched, || Ok(true)),
            Ok(PublishOutcome::Published { .. })
        ));
        assert_eq!(
            lookup(&reopened).outcome.into_stored().unwrap().manifest(),
            &enriched
        );
        for removed in [1, 0] {
            let report = reopened.gc_unreferenced(|_| true).unwrap();
            assert_eq!(report.removed_blobs, removed);
            assert!(!obsolete.try_exists().unwrap());
            for bytes in [
                PAYLOAD,
                b"names",
                NAMES,
                b"conflict",
                b"children",
                b"diverged",
            ] {
                assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
            }
            let current = lookup(&store).outcome.into_stored().unwrap();
            assert_eq!(current.manifest(), &enriched);
            assert_eq!(
                current.read_optional_artifact(&enriched.artifacts[2]),
                ReadOutcome::Stored(NAMES.to_vec())
            );
        }
    }
}

#[test]
fn third_unreferenced_quarantined_enrichment_releases_obsolete_blobs() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    publish(&store, &sample()).unwrap();
    drop(lookup(&store).outcome.into_stored().unwrap());
    let enriched = interrupted_enrichment(&store, sample());
    let live = store.manifest_path(enriched.k1, enriched.generation_key());
    fs::remove_file(store.blob_path(enriched.artifacts[1].blob_digest)).unwrap();
    assert!(lookup(&store).isolated_path.is_some());
    assert!(live.with_extension("enrich").is_dir());
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    for removed in [2, 0] {
        let report = reopened.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.removed_blobs, removed);
        assert!(!reopened.blob_path(hash(b"obsolete")).try_exists().unwrap());
        assert!(!reopened.blob_path(hash(PAYLOAD)).try_exists().unwrap());
        assert!(!live.with_extension("enrich").try_exists().unwrap());
        assert!(lookup(&reopened).outcome.into_stored().is_none());
    }
}

#[test]
fn third_obsolete_installed_enrichment_needs_no_quarantining_lookup() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    publish(&store, &sample()).unwrap();
    drop(lookup(&store).outcome.into_stored().unwrap());
    let enriched = interrupted_enrichment(&store, sample());
    let live = store.manifest_path(enriched.k1, enriched.generation_key());
    fs::remove_file(store.blob_path(hash(NAMES))).unwrap();
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    for removed in [2, 0] {
        assert_eq!(
            reopened.gc_unreferenced(|_| true).unwrap().removed_blobs,
            removed
        );
        assert!(!live.try_exists().unwrap());
        assert!(!live.with_extension("enrich").try_exists().unwrap());
        for bytes in [PAYLOAD, b"obsolete"] {
            assert!(!store.blob_path(hash(bytes)).try_exists().unwrap());
        }
        assert!(lookup(&reopened).outcome.into_stored().is_none());
    }
}

#[test]
fn third_archived_conflict_does_not_retain_an_abandoned_same_key_successor() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    publish(&store, &sample()).unwrap();
    let successor = successor_with_companion(&store).manifest().clone();
    let enriched = interrupted_enrichment(&store, successor);
    let live = store.manifest_path(enriched.k1, enriched.generation_key());
    fs::remove_file(store.blob_path(hash(NAMES))).unwrap();
    assert!(lookup(&store).isolated_path.is_some());
    for removed in [2, 0] {
        assert_eq!(
            store.gc_unreferenced(|_| true).unwrap().removed_blobs,
            removed
        );
        assert!(!live.with_extension("enrich").try_exists().unwrap());
        for bytes in [PAYLOAD, b"conflict"] {
            assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
        }
        for bytes in [b"names".as_slice(), b"obsolete"] {
            assert!(!store.blob_path(hash(bytes)).try_exists().unwrap());
        }
    }
}

#[test]
fn third_pending_enrichment_allows_damaged_optional_omission_only_after_reader_release() {
    for read_first in [false, true] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        drop(lookup(&store).outcome.into_stored().unwrap());
        let mut omitted = interrupted_enrichment(&store, sample());
        let reader = read_first.then(|| lookup(&store).outcome.into_stored().unwrap());
        let names = &mut omitted.artifacts[1];
        fs::remove_file(store.blob_path(names.blob_digest)).unwrap();
        names.optional_omitted = true;
        names.blob_digest = SnapshotHash::ZERO;
        names.byte_len = 0;
        if let Some(reader) = reader {
            assert!(
                matches!(publish(&store, &omitted), Err(CrabinaryError::Io { source, .. })
                if source.kind() == io::ErrorKind::WouldBlock)
            );
            drop(reader);
        }
        assert!(lookup(&store).isolated_path.is_some());
        assert!(matches!(
            publish(&store, &omitted),
            Ok(PublishOutcome::Published { .. })
        ));
        let current = lookup(&store).outcome.into_stored().unwrap();
        assert_eq!(current.manifest(), &omitted);
        assert_eq!(
            current.read_optional_artifact(&omitted.artifacts[1]),
            ReadOutcome::IntentionallyOmitted
        );
        drop(current);
        let restored = publish_names(&store);
        assert_eq!(
            lookup(&store).outcome.into_stored().unwrap().manifest(),
            &restored
        );
    }
}

#[test]
fn third_reenrichment_after_optional_omission_retires_the_original_parent_witness() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let enriched = interrupted_enrichment(&store, archived_child_parent(&store));
    let mut omitted = enriched.clone();
    let names = &mut omitted.artifacts[2];
    fs::remove_file(store.blob_path(names.blob_digest)).unwrap();
    names.optional_omitted = true;
    names.blob_digest = SnapshotHash::ZERO;
    names.byte_len = 0;
    assert!(matches!(
        publish(&store, &omitted),
        Ok(PublishOutcome::Published { .. })
    ));
    let current = lookup(&store).outcome.into_stored().unwrap();
    assert_eq!(current.manifest(), &omitted);
    assert_eq!(
        current.read_optional_artifact(&omitted.artifacts[2]),
        ReadOutcome::IntentionallyOmitted
    );
    drop(current);
    let mut staged = stage(&store);
    staged.stage_blob_bytes(NAMES).unwrap();
    assert!(matches!(
        staged.commit(&enriched, || Ok(true)),
        Ok(PublishOutcome::Published { .. })
    ));
    let obsolete = store.blob_path(hash(b"obsolete"));
    for removed in [1, 0] {
        let report = store.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.removed_blobs, removed);
        assert!(!obsolete.try_exists().unwrap());
        for bytes in [
            PAYLOAD,
            b"names",
            NAMES,
            b"conflict",
            b"children",
            b"diverged",
        ] {
            assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
        }
        assert_eq!(
            lookup(&store).outcome.into_stored().unwrap().manifest(),
            &enriched
        );
    }
}

#[test]
fn third_covering_reenrichment_of_a_pending_omission_retires_both_witnesses() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let enriched = interrupted_enrichment(&store, archived_child_parent(&store));
    let mut omitted = enriched.clone();
    for entry in &mut omitted.artifacts[1..] {
        fs::remove_file(store.blob_path(entry.blob_digest)).unwrap();
        entry.optional_omitted = true;
        entry.blob_digest = SnapshotHash::ZERO;
        entry.byte_len = 0;
    }
    assert!(matches!(
        publish(&store, &omitted),
        Ok(PublishOutcome::Published { .. })
    ));
    let current = lookup(&store).outcome.into_stored().unwrap();
    assert_eq!(current.manifest(), &omitted);
    for entry in &omitted.artifacts[1..] {
        assert_eq!(
            current.read_optional_artifact(entry),
            ReadOutcome::IntentionallyOmitted
        );
    }
    drop(current);
    let mut restored = omitted.clone();
    restored.artifacts[1] = enriched.artifacts[1].clone();
    let mut staged = stage(&store);
    staged.stage_blob_bytes(b"names").unwrap();
    assert!(matches!(
        staged.commit(&restored, || Ok(true)),
        Ok(PublishOutcome::Published { .. })
    ));
    let obsolete = store.blob_path(hash(b"obsolete"));
    for removed in [1, 0] {
        let report = store.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.removed_blobs, removed);
        assert!(!obsolete.try_exists().unwrap());
        for bytes in [PAYLOAD, b"names", b"conflict", b"children", b"diverged"] {
            assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
        }
        let current = lookup(&store).outcome.into_stored().unwrap();
        assert_eq!(current.manifest(), &restored);
        assert_eq!(
            current.read_optional_artifact(&restored.artifacts[1]),
            ReadOutcome::Stored(b"names".to_vec())
        );
        assert_eq!(
            current.read_optional_artifact(&restored.artifacts[2]),
            ReadOutcome::IntentionallyOmitted
        );
    }
}

fn pending_optional_pair(
    store: &GenerationStore,
    missing: &[&[u8]],
) -> (GenerationManifest, GenerationManifest) {
    let enriched = interrupted_enrichment(store, archived_child_parent(store));
    publish_omission(store, enriched, missing)
}

fn publish_omission(
    store: &GenerationStore,
    enriched: GenerationManifest,
    missing: &[&[u8]],
) -> (GenerationManifest, GenerationManifest) {
    let mut omitted = enriched.clone();
    for bytes in missing {
        fs::remove_file(store.blob_path(hash(bytes))).unwrap();
    }
    for entry in &mut omitted.artifacts[1..] {
        entry.optional_omitted = true;
        entry.blob_digest = SnapshotHash::ZERO;
        entry.byte_len = 0;
    }
    assert!(matches!(
        publish(store, &omitted),
        Ok(PublishOutcome::Published { .. })
    ));
    assert_eq!(
        lookup(store).outcome.into_stored().unwrap().manifest(),
        &omitted
    );
    (enriched, omitted)
}

#[test]
fn third_pending_omission_isolates_deterministic_conflict_even_with_reader() {
    for active in [false, true] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let (_, omitted) = pending_optional_pair(&store, &[NAMES]);
        let reader = active.then(|| lookup(&store).outcome.into_stored().unwrap());
        assert_pending_conflict(&store, &omitted, omitted.clone());
        drop(reader);
        let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
        assert!(lookup(&reopened).outcome.into_stored().is_none());
    }
}

#[test]
fn third_damaged_installed_enrichment_isolates_conflict_even_with_reader() {
    for active in [false, true] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let parent = archived_child_parent(&store);
        let live = store.manifest_path(parent.k1, parent.generation_key());
        let prior = live.with_extension(format!("{}.lease", hash(&parent.to_bytes().unwrap())));
        let enriched = interrupted_enrichment(&store, parent);
        let reader = active.then(|| lookup(&store).outcome.into_stored().unwrap());
        fs::remove_file(store.blob_path(hash(NAMES))).unwrap();
        assert_pending_conflict(&store, &enriched, sample());
        drop(reader);
        let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
        assert!(lookup(&reopened).outcome.into_stored().is_none());
        assert!(!prior.try_exists().unwrap());
        let mut staged = stage(&reopened);
        staged.stage_blob_bytes(NAMES).unwrap();
        staged.commit(&enriched, || Ok(true)).unwrap();
        assert_covering_collection(&reopened, &enriched, 1);
    }
}

#[test]
fn third_collection_reconciles_a_sealed_damaged_enrichment_before_tracing_readers() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let parent = archived_child_parent(&store);
    let live = store.manifest_path(parent.k1, parent.generation_key());
    let prior = live.with_extension(format!("{}.lease", hash(&parent.to_bytes().unwrap())));
    let enriched = interrupted_enrichment(&store, parent);
    fs::remove_file(store.blob_path(hash(NAMES))).unwrap();
    disagreement(&store, Interruption::SealSync);
    assert!(prior.try_exists().unwrap());
    assert!(live.with_extension("enrich").try_exists().unwrap());
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    let report = reopened.gc_unreferenced(|_| true).unwrap();
    assert_eq!(report.removed_blobs, 1);
    assert!(!prior.try_exists().unwrap());
    let target = live.with_extension(format!("{}.lease", hash(&enriched.to_bytes().unwrap())));
    assert!(target.try_exists().unwrap());
    assert!(!live.try_exists().unwrap());
    assert!(!live.with_extension("enrich").try_exists().unwrap());
    assert!(!store.blob_path(hash(b"obsolete")).try_exists().unwrap());
    let mut staged = stage(&reopened);
    staged.stage_blob_bytes(NAMES).unwrap();
    staged.commit(&enriched, || Ok(true)).unwrap();
    for _ in 0..2 {
        assert_eq!(reopened.gc_unreferenced(|_| true).unwrap().removed_blobs, 0);
        assert_eq!(
            lookup(&reopened).outcome.into_stored().unwrap().manifest(),
            &enriched
        );
    }
}

fn assert_pending_conflict(
    store: &GenerationStore,
    installed: &GenerationManifest,
    mut incoming: GenerationManifest,
) {
    let live = store.manifest_path(installed.k1, installed.generation_key());
    let mut staged = store.begin_stage(request()).unwrap();
    incoming.artifacts[0].blob_digest = staged.stage_blob_bytes(b"diverged").unwrap();
    assert!(matches!(
        staged.commit(&incoming, || Ok(true)),
        Err(CrabinaryError::CacheConflict { .. })
    ));
    assert!(!live.try_exists().unwrap());
    assert!(!live.with_extension("enrich").try_exists().unwrap());
    let archived = store.root().join("isolated").join(installed.k1.to_string());
    let original = installed.to_bytes().unwrap();
    let pair = fs::read_dir(archived)
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .find(|path| fs::read(path.join("existing.manifest")).is_ok_and(|bytes| bytes == original))
        .unwrap();
    assert_eq!(
        fs::read(pair.join("incoming.manifest")).unwrap(),
        incoming.to_bytes().unwrap()
    );
    assert!(lookup(store).outcome.into_stored().is_none());
}

#[test]
fn third_interrupted_partial_covering_then_interrupted_restore_reconciles_both_leases() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let (enriched, mut partial) = pending_optional_pair(&store, &[NAMES]);
    let live = store.manifest_path(enriched.k1, enriched.generation_key());
    let omission = live.with_extension(format!("{}.lease", hash(&partial.to_bytes().unwrap())));
    partial.artifacts[2] = enriched.artifacts[2].clone();
    for (record, blob) in [(&partial, NAMES), (&enriched, b"names".as_slice())] {
        let bytes = record.to_bytes().unwrap();
        let blocked = live.with_extension(format!("{}.lease", hash(&bytes)));
        fs::create_dir(&blocked).unwrap();
        let mut staged = stage(&store);
        staged.stage_blob_bytes(blob).unwrap();
        assert!(matches!(
            staged.commit(record, || Ok(true)),
            Err(CrabinaryError::Io { .. })
        ));
        fs::remove_dir(blocked).unwrap();
        assert_eq!(fs::read(&live).unwrap(), bytes);
        if record == &partial {
            assert!(omission.is_file());
        }
    }
    assert_covering_collection(&store, &enriched, 1);
}

fn assert_covering_collection(
    store: &GenerationStore,
    record: &GenerationManifest,
    first_removed: usize,
) {
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    for removed in [first_removed, 0] {
        let report = reopened.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.removed_blobs, removed);
        let obsolete = reopened.blob_path(hash(b"obsolete"));
        if first_removed != 0 {
            assert!(!obsolete.try_exists().unwrap());
        } else {
            assert_eq!(fs::read(obsolete).unwrap(), b"obsolete");
        }
        for bytes in [PAYLOAD, b"names", b"conflict", b"children", b"diverged"] {
            assert_eq!(fs::read(reopened.blob_path(hash(bytes))).unwrap(), bytes);
        }
        if !record.artifacts[2].optional_omitted {
            assert_eq!(fs::read(reopened.blob_path(hash(NAMES))).unwrap(), NAMES);
        }
        assert_eq!(
            lookup(&reopened).outcome.into_stored().unwrap().manifest(),
            record
        );
    }
}

#[test]
fn third_covering_only_the_omission_preserves_the_archived_parents_outputs() {
    for (quarantine, exact) in [(false, false), (true, false), (true, true)] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let missing: &[&[u8]] = if quarantine {
            &[b"names", NAMES]
        } else {
            &[NAMES]
        };
        let (enriched, mut restored) = pending_optional_pair(&store, missing);
        let mut incremental = restored.clone();
        incremental.artifacts[1] = enriched.artifacts[1].clone();
        restored.artifacts[2] = enriched.artifacts[2].clone();
        let mut staged = stage(&store);
        staged.stage_blob_bytes(NAMES).unwrap();
        assert!(matches!(
            staged.commit(&restored, || Ok(true)),
            Ok(PublishOutcome::Published { .. })
        ));
        if quarantine {
            fs::remove_file(store.blob_path(hash(NAMES))).unwrap();
            assert!(lookup(&store).isolated_path.is_some());
            let mut staged = stage(&store);
            staged.stage_blob_bytes(NAMES).unwrap();
            staged.commit(&restored, || Ok(true)).unwrap();
        } else {
            assert_covering_collection(&store, &restored, 0);
        }
        let retry = if exact { &enriched } else { &incremental };
        let mut staged = stage(&store);
        staged.stage_blob_bytes(b"names").unwrap();
        assert!(matches!(
            staged.commit(retry, || Ok(true)),
            Ok(PublishOutcome::Published { .. })
        ));
        assert_covering_collection(&store, &enriched, 1);
    }
}

fn interrupted_optional_triple(store: &GenerationStore) -> GenerationManifest {
    let mut enriched = archived_child_parent(store);
    let mut staged = stage(store);
    stage_names(&mut staged, &mut enriched);
    enriched.artifacts.push(StoredArtifactEntry {
        kind: ArtifactKind::Other,
        logical_path: "$TARGET/debug/extra".into(),
        blob_digest: staged.stage_blob_bytes(b"extra").unwrap(),
        byte_len: 5,
        mandatory: false,
        optional_omitted: false,
    });
    interrupt_staged_enrichment(store, staged, enriched)
}

#[test]
fn third_installed_covering_advances_with_an_optional_output_still_omitted() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let enriched = interrupted_optional_triple(&store);
    let (enriched, mut partial) = publish_omission(&store, enriched, &[b"extra"]);
    partial.artifacts[2] = enriched.artifacts[2].clone();
    publish(&store, &partial).unwrap();
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    partial.artifacts[1] = enriched.artifacts[1].clone();
    assert!(matches!(
        publish(&reopened, &partial),
        Ok(PublishOutcome::Published { .. })
    ));
    assert_covering_collection(&reopened, &partial, 1);
    let current = lookup(&reopened).outcome.into_stored().unwrap();
    for (entry, bytes) in partial.artifacts[1..3]
        .iter()
        .zip([b"names".as_slice(), NAMES])
    {
        assert_eq!(
            current.read_optional_artifact(entry),
            ReadOutcome::Stored(bytes.to_vec())
        );
    }
    assert_eq!(
        current.read_optional_artifact(&partial.artifacts[3]),
        ReadOutcome::IntentionallyOmitted
    );
}

#[test]
fn third_quarantined_partial_covering_transfers_its_lease_on_restore_and_restart() {
    for interrupt in [false, true] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let enriched = interrupted_optional_triple(&store);
        let (enriched, mut partial) = publish_omission(&store, enriched, &[NAMES]);
        let mut incompatible = partial.clone();
        incompatible.artifacts[1] = enriched.artifacts[1].clone();
        partial.artifacts[2..].clone_from_slice(&enriched.artifacts[2..]);
        let mut staged = stage(&store);
        staged.stage_blob_bytes(NAMES).unwrap();
        staged.commit(&partial, || Ok(true)).unwrap();
        let parent = lookup(&store).outcome.into_stored().unwrap();
        let child = descendant(&store, b"retained", &[&parent]);
        drop(parent);
        fs::remove_file(store.blob_path(hash(NAMES))).unwrap();
        assert!(lookup(&store).isolated_path.is_some());
        let live = store.manifest_path(enriched.k1, enriched.generation_key());
        let covering = live.with_extension(format!("{}.lease", hash(&partial.to_bytes().unwrap())));
        assert!(publish(&store, &incompatible).is_err());
        assert!(!live.try_exists().unwrap());
        store.gc_unreferenced(|_| true).unwrap();
        assert!(live.with_extension("enrich").try_exists().unwrap());
        assert!(covering.try_exists().unwrap());
        assert_eq!(fs::read(store.blob_path(hash(b"extra"))).unwrap(), b"extra");
        let bytes = enriched.to_bytes().unwrap();
        let blocked = live.with_extension(format!("{}.lease", hash(&bytes)));
        if interrupt {
            fs::create_dir(&blocked).unwrap();
        }
        let mut staged = stage(&store);
        staged.stage_blob_bytes(NAMES).unwrap();
        let result = staged.commit(&enriched, || Ok(true));
        if interrupt {
            assert!(matches!(result, Err(CrabinaryError::Io { .. })));
            fs::remove_dir(blocked).unwrap();
        } else {
            assert!(matches!(result, Ok(PublishOutcome::Published { .. })));
        }
        assert_eq!(fs::read(&live).unwrap(), bytes);
        assert_covering_collection(&store, &enriched, 1);
        assert!(!covering.try_exists().unwrap());
        assert!(!live.with_extension("enrich").try_exists().unwrap());
        assert_eq!(fs::read(store.blob_path(hash(b"extra"))).unwrap(), b"extra");
        drop(child);
    }
}

fn snapshot_journal(dir: &Path) -> Vec<(PathBuf, Vec<u8>)> {
    let mut snapshot = Vec::new();
    let mut pending = vec![dir.to_path_buf()];
    while let Some(current) = pending.pop() {
        for entry in fs::read_dir(current).unwrap() {
            let path = entry.unwrap().path();
            if path.is_dir() {
                pending.push(path);
            } else {
                snapshot.push((
                    path.strip_prefix(dir).unwrap().to_path_buf(),
                    fs::read(&path).unwrap(),
                ));
            }
        }
    }
    snapshot.sort();
    snapshot
}

#[test]
fn third_quarantined_covering_rejects_superset_repromotion_and_preserves_exact_repair() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let enriched = interrupted_optional_triple(&store);
    let (enriched, omitted) = publish_omission(&store, enriched, &[b"names", NAMES]);
    let mut partial = omitted.clone();
    partial.artifacts[2] = enriched.artifacts[2].clone();
    {
        let mut staged = stage(&store);
        staged.stage_blob_bytes(NAMES).unwrap();
        assert!(matches!(
            staged.commit(&partial, || Ok(true)),
            Ok(PublishOutcome::Published { .. })
        ));
    }
    fs::remove_file(store.blob_path(hash(NAMES))).unwrap();
    assert!(lookup(&store).isolated_path.is_some());
    let live = store.manifest_path(enriched.k1, enriched.generation_key());
    assert!(!live.try_exists().unwrap());
    let journal = live.with_extension("enrich");
    let journal_snapshot = snapshot_journal(&journal);
    let mut superset = partial.clone();
    superset.artifacts[3] = enriched.artifacts[3].clone();
    {
        let mut staged = stage(&store);
        staged.stage_blob_bytes(NAMES).unwrap();
        staged.stage_blob_bytes(b"extra").unwrap();
        assert!(staged.commit(&superset, || Ok(true)).is_err());
    }
    assert!(!live.try_exists().unwrap());
    assert_eq!(snapshot_journal(&journal), journal_snapshot);
    let enriched_bytes = enriched.to_bytes().unwrap();
    let blocked = live.with_extension(format!("{}.lease", hash(&enriched_bytes)));
    fs::create_dir(&blocked).unwrap();
    {
        let mut staged = stage(&store);
        staged.stage_blob_bytes(b"names").unwrap();
        assert!(matches!(
            staged.commit(&enriched, || Ok(true)),
            Err(CrabinaryError::Io { .. })
        ));
    }
    fs::remove_dir(blocked).unwrap();
    assert_eq!(fs::read(&live).unwrap(), enriched_bytes);
    let restored_journal_snapshot = snapshot_journal(&journal);
    fs::remove_file(store.blob_path(hash(b"names"))).unwrap();
    {
        let mut staged = stage(&store);
        staged.stage_blob_bytes(NAMES).unwrap();
        staged.stage_blob_bytes(b"extra").unwrap();
        assert!(staged.commit(&superset, || Ok(true)).is_err());
    }
    assert_eq!(fs::read(&live).unwrap(), enriched_bytes);
    assert_eq!(snapshot_journal(&journal), restored_journal_snapshot);
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    fs::remove_file(&live).unwrap();
    assert_eq!(snapshot_journal(&journal), restored_journal_snapshot);
    let mut staged = stage(&reopened);
    staged.stage_blob_bytes(b"names").unwrap();
    assert!(matches!(
        staged.commit(&enriched, || Ok(true)),
        Ok(PublishOutcome::Published { .. } | PublishOutcome::AlreadyPublished { .. })
    ));
    let obsolete = reopened.blob_path(hash(b"obsolete"));
    for _ in 0..2 {
        reopened.gc_unreferenced(|_| true).unwrap();
        assert!(!obsolete.try_exists().unwrap());
        for bytes in [b"names".as_slice(), NAMES, b"extra".as_slice()] {
            assert_eq!(fs::read(reopened.blob_path(hash(bytes))).unwrap(), bytes);
        }
        let current = lookup(&reopened).outcome.into_stored().unwrap();
        assert_eq!(current.manifest(), &enriched);
        for (entry, bytes) in
            enriched.artifacts[1..]
                .iter()
                .zip([b"names".as_slice(), NAMES, b"extra".as_slice()])
        {
            assert_eq!(
                current.read_optional_artifact(entry),
                ReadOutcome::Stored(bytes.to_vec())
            );
        }
    }
}

fn interrupt_covering_journal(blocked_name: &str) {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let (enriched, omitted) = pending_optional_pair(&store, &[b"names", NAMES]);
    let mut restored = omitted.clone();
    restored.artifacts[1] = enriched.artifacts[1].clone();
    let key = restored.generation_key();
    let live = store.manifest_path(restored.k1, key);
    let journal = live.with_extension("enrich");
    let blocked = journal.join(blocked_name);
    {
        let EnrichmentRecovery::Pending(pending) = store
            .recover_enrichment(restored.k1, key, Some(&restored))
            .unwrap()
        else {
            panic!("expected a pending enrichment");
        };
        let mut staged = stage(&store);
        staged.stage_blob_bytes(b"names").unwrap();
        let tmp = staged.staging_dir.join("manifest.tmp");
        fs::write(&tmp, restored.to_bytes().unwrap()).unwrap();
        fs::set_permissions(&tmp, fs::Permissions::from_mode(0o444)).unwrap();
        let (_, incoming) = load_manifest(&tmp, restored.k1, key, None)
            .unwrap()
            .into_stored()
            .unwrap();
        let (_, current) = load_manifest(&live, restored.k1, key, None)
            .unwrap()
            .into_stored()
            .unwrap();
        fs::create_dir(&blocked).unwrap();
        assert!(
            pending
                .install_covering(&staged, &live, &current, &incoming)
                .is_err()
        );
        assert_eq!(fs::read(&live).unwrap(), omitted.to_bytes().unwrap());
        if blocked_name == "covering" {
            assert!(current.current(&journal.join("omission")).unwrap());
        }
        fs::remove_dir(blocked).unwrap();
    }
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    assert_eq!(reopened.gc_unreferenced(|_| true).unwrap().removed_blobs, 0);
    assert_eq!(
        lookup(&reopened).outcome.into_stored().unwrap().manifest(),
        &omitted
    );
    let mut staged = stage(&reopened);
    staged.stage_blob_bytes(b"names").unwrap();
    assert!(matches!(
        staged.commit(&restored, || Ok(true)),
        Ok(PublishOutcome::Published { .. })
    ));
    assert_covering_collection(&reopened, &restored, 1);
}

#[test]
fn third_failed_omission_write_leaves_no_orphan_covering() {
    interrupt_covering_journal("omission");
}

#[test]
fn third_failed_covering_write_keeps_the_live_omission_witness() {
    interrupt_covering_journal("covering");
}

#[test]
fn third_interrupted_same_byte_covering_retry_recovers_the_installed_inode() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let (enriched, mut restored) = pending_optional_pair(&store, &[b"names", NAMES]);
    restored.artifacts[1] = enriched.artifacts[1].clone();
    let live = store.manifest_path(restored.k1, restored.generation_key());
    let backup = store.root().join("saved.omission");
    fs::hard_link(&live, &backup).unwrap();
    let bytes = restored.to_bytes().unwrap();
    let blocked = live.with_extension(format!("{}.lease", hash(&bytes)));
    fs::create_dir(&blocked).unwrap();
    let interrupt_transfer = || {
        let mut staged = stage(&store);
        staged.stage_blob_bytes(b"names").unwrap();
        assert!(matches!(
            staged.commit(&restored, || Ok(true)),
            Err(CrabinaryError::Io { .. })
        ));
        assert_eq!(fs::read(&live).unwrap(), bytes);
    };
    interrupt_transfer();
    fs::rename(backup, &live).unwrap();
    interrupt_transfer();
    fs::remove_dir(blocked).unwrap();
    assert_covering_collection(&store, &restored, 1);
}

#[test]
fn third_interrupted_covering_replacement_keeps_the_pending_omission_installed() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let enriched = interrupted_enrichment(&store, archived_child_parent(&store));
    let mut omitted = enriched.clone();
    for entry in &mut omitted.artifacts[1..] {
        fs::remove_file(store.blob_path(entry.blob_digest)).unwrap();
        entry.optional_omitted = true;
        entry.blob_digest = SnapshotHash::ZERO;
        entry.byte_len = 0;
    }
    assert!(matches!(
        publish(&store, &omitted),
        Ok(PublishOutcome::Published { .. })
    ));
    let current = lookup(&store).outcome.into_stored().unwrap();
    assert_eq!(current.manifest(), &omitted);
    drop(current);
    let mut restored = omitted.clone();
    restored.artifacts[1] = enriched.artifacts[1].clone();
    let live = store.manifest_path(restored.k1, restored.generation_key());
    let bytes = omitted.to_bytes().unwrap();
    let mut staged = stage(&store);
    staged.stage_blob_bytes(b"names").unwrap();
    let incoming_path = staged.staging_dir.join("incoming.manifest");
    fs::write(&incoming_path, restored.to_bytes().unwrap()).unwrap();
    fs::set_permissions(&incoming_path, fs::Permissions::from_mode(0o444)).unwrap();
    let (_, incoming) = load_manifest(&incoming_path, restored.k1, restored.generation_key(), None)
        .unwrap()
        .into_stored()
        .unwrap();
    let (_, current) = load_manifest(&live, restored.k1, restored.generation_key(), None)
        .unwrap()
        .into_stored()
        .unwrap();
    fs::create_dir(staged.staging_dir.join("manifest.tmp")).unwrap();
    let EnrichmentRecovery::Pending(pending) = store
        .recover_enrichment(restored.k1, restored.generation_key(), Some(&restored))
        .unwrap()
    else {
        panic!("expected a pending enrichment");
    };
    assert!(
        pending
            .install_covering(&staged, &live, &current, &incoming)
            .is_err()
    );
    assert_eq!(fs::read(&live).unwrap(), bytes);
    drop(staged);
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    let intact = lookup(&reopened).outcome.into_stored().unwrap();
    assert_eq!(intact.manifest(), &omitted);
    assert_eq!(
        intact.read_optional_artifact(&omitted.artifacts[1]),
        ReadOutcome::IntentionallyOmitted
    );
    drop(intact);
    let mut staged = stage(&reopened);
    staged.stage_blob_bytes(b"names").unwrap();
    assert!(matches!(
        staged.commit(&restored, || Ok(true)),
        Ok(PublishOutcome::Published { .. })
    ));
    let obsolete = reopened.blob_path(hash(b"obsolete"));
    for removed in [1, 0] {
        let report = reopened.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.removed_blobs, removed);
        assert!(!obsolete.try_exists().unwrap());
        for bytes in [PAYLOAD, b"names", b"conflict", b"children", b"diverged"] {
            assert_eq!(fs::read(reopened.blob_path(hash(bytes))).unwrap(), bytes);
        }
        let current = lookup(&reopened).outcome.into_stored().unwrap();
        assert_eq!(current.manifest(), &restored);
    }
}

#[test]
fn third_interrupted_covering_transfer_reconciles_recorded_witnesses_on_reopen() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let enriched = interrupted_enrichment(&store, archived_child_parent(&store));
    let mut omitted = enriched.clone();
    for entry in &mut omitted.artifacts[1..] {
        fs::remove_file(store.blob_path(entry.blob_digest)).unwrap();
        entry.optional_omitted = true;
        entry.blob_digest = SnapshotHash::ZERO;
        entry.byte_len = 0;
    }
    assert!(matches!(
        publish(&store, &omitted),
        Ok(PublishOutcome::Published { .. })
    ));
    let current = lookup(&store).outcome.into_stored().unwrap();
    assert_eq!(current.manifest(), &omitted);
    for entry in &omitted.artifacts[1..] {
        assert_eq!(
            current.read_optional_artifact(entry),
            ReadOutcome::IntentionallyOmitted
        );
    }
    drop(current);
    let mut restored = omitted.clone();
    restored.artifacts[1] = enriched.artifacts[1].clone();
    let live = store.manifest_path(restored.k1, restored.generation_key());
    let bytes = restored.to_bytes().unwrap();
    let blocked = live.with_extension(format!("{}.lease", hash(&bytes)));
    fs::create_dir(&blocked).unwrap();
    let mut staged = stage(&store);
    staged.stage_blob_bytes(b"names").unwrap();
    assert!(matches!(
        staged.commit(&restored, || Ok(true)),
        Err(CrabinaryError::Io { .. })
    ));
    assert_eq!(fs::read(&live).unwrap(), bytes);
    fs::remove_dir(&blocked).unwrap();
    substitute(&store, &restored, "same-bytes");
    let mut retry = stage(&store);
    retry.stage_blob_bytes(b"names").unwrap();
    assert!(retry.commit(&restored, || Ok(true)).is_err());
    assert!(live.with_extension("enrich").join("covering").is_file());
    fs::remove_file(&live).unwrap();
    fs::hard_link(store.root().join("prior"), &live).unwrap();
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    let obsolete = reopened.blob_path(hash(b"obsolete"));
    for removed in [1, 0] {
        let report = reopened.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.removed_blobs, removed);
        assert!(!obsolete.try_exists().unwrap());
        for bytes in [PAYLOAD, b"names", b"conflict", b"children", b"diverged"] {
            assert_eq!(fs::read(reopened.blob_path(hash(bytes))).unwrap(), bytes);
        }
        let current = lookup(&reopened).outcome.into_stored().unwrap();
        assert_eq!(current.manifest(), &restored);
        assert_eq!(
            current.read_optional_artifact(&restored.artifacts[1]),
            ReadOutcome::Stored(b"names".to_vec())
        );
        assert_eq!(
            current.read_optional_artifact(&restored.artifacts[2]),
            ReadOutcome::IntentionallyOmitted
        );
    }
}

#[test]
fn third_interrupted_restore_retires_only_the_recorded_omission_lease() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let enriched = interrupted_enrichment(&store, archived_child_parent(&store));
    let mut omitted = enriched.clone();
    let names = &mut omitted.artifacts[1];
    fs::remove_file(store.blob_path(names.blob_digest)).unwrap();
    names.optional_omitted = true;
    names.blob_digest = SnapshotHash::ZERO;
    names.byte_len = 0;
    assert!(matches!(
        publish(&store, &omitted),
        Ok(PublishOutcome::Published { .. })
    ));
    let omission = lookup(&store).outcome.into_stored().unwrap();
    assert_eq!(omission.manifest(), &omitted);
    drop(omission);
    let live = store.manifest_path(enriched.k1, enriched.generation_key());
    let bytes = enriched.to_bytes().unwrap();
    let blocked = live.with_extension(format!("{}.lease", hash(&bytes)));
    fs::create_dir(&blocked).unwrap();
    let mut staged = stage(&store);
    staged.stage_blob_bytes(b"names").unwrap();
    assert!(matches!(
        staged.commit(&enriched, || Ok(true)),
        Err(CrabinaryError::Io { .. })
    ));
    assert_eq!(fs::read(&live).unwrap(), bytes);
    fs::remove_dir(&blocked).unwrap();
    let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
    let obsolete = reopened.blob_path(hash(b"obsolete"));
    for removed in [1, 0] {
        let report = reopened.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.removed_blobs, removed);
        assert!(!obsolete.try_exists().unwrap());
        for bytes in [
            PAYLOAD,
            b"names",
            NAMES,
            b"conflict",
            b"children",
            b"diverged",
        ] {
            assert_eq!(fs::read(reopened.blob_path(hash(bytes))).unwrap(), bytes);
        }
        let current = lookup(&reopened).outcome.into_stored().unwrap();
        assert_eq!(current.manifest(), &enriched);
    }
}

#[test]
fn third_collection_finishes_interrupted_enrichment_with_or_without_a_new_reader() {
    for read_first in [false, true] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let enriched = interrupted_enrichment(&store, archived_child_parent(&store));
        let reopened = GenerationStore::open(store.root().to_owned()).unwrap();
        let reader = read_first.then(|| lookup(&store).outcome.into_stored().unwrap());
        for removed in [1, 0] {
            let report = reopened.gc_unreferenced(|_| true).unwrap();
            assert_eq!(report.removed_blobs, removed);
            assert!(!store.blob_path(hash(b"obsolete")).try_exists().unwrap());
            for bytes in [PAYLOAD, b"conflict", b"children", b"diverged"] {
                assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
            }
            let current = lookup(&reopened).outcome.into_stored().unwrap();
            let retained = reader.as_ref().unwrap_or(&current);
            assert_eq!(retained.manifest(), &enriched);
            for (entry, bytes) in enriched.artifacts.iter().zip([PAYLOAD, b"names", NAMES]) {
                assert_eq!(
                    retained.read_optional_artifact(entry),
                    ReadOutcome::Stored(bytes.to_vec())
                );
            }
        }
    }
}

#[test]
fn resolve_enriched_successor_releases_unrelated_blobs_only_after_exact_repair() {
    for child_first in [false, true] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let first = successor_with_companion(&store);
        let mut enriched = first.manifest().clone();
        if child_first {
            drop(disputed_child(&store, &first));
        }
        drop(first);

        let incoming = publish_names(&store);
        enriched.artifacts.push(incoming.artifacts[1].clone());
        if !child_first {
            let parent = lookup(&store).outcome.into_stored().unwrap();
            assert_eq!(parent.manifest(), &enriched);
            drop(disputed_child(&store, &parent));
        }
        substitute(&store, &enriched, "missing");
        drop(descendant(&store, b"obsolete", &[]));
        let obsolete = store.blob_path(hash(b"obsolete"));
        let collector = GenerationStore::open(store.root().to_owned()).unwrap();
        for _ in 0..2 {
            collector.gc_unreferenced(|_| true).unwrap();
            for bytes in [PAYLOAD, b"names", NAMES, b"obsolete"] {
                assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
            }
        }

        publish(&store, &enriched).unwrap();
        for _ in 0..2 {
            collector.gc_unreferenced(|_| true).unwrap();
            assert!(!obsolete.try_exists().unwrap());
            let restored = lookup(&store).outcome.into_stored().unwrap();
            assert_eq!(restored.manifest(), &enriched);
            for (entry, bytes) in enriched.artifacts.iter().zip([PAYLOAD, b"names", NAMES]) {
                assert_eq!(
                    restored.read_optional_artifact(entry),
                    ReadOutcome::Stored(bytes.to_vec())
                );
            }
        }
    }
}

#[test]
fn resolve_enrichment_preserves_a_missing_same_key_predecessors_distinct_companion() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    publish(&store, &sample()).unwrap();
    let parent = successor_with_companion(&store);
    drop(disputed_child(&store, &parent));
    substitute(&store, parent.manifest(), "missing");
    drop(parent);

    publish(&store, &sample()).unwrap();
    drop(lookup(&store).outcome.into_stored().unwrap());
    publish_names(&store);
    drop(lookup(&store).outcome.into_stored().unwrap());
    for _ in 0..2 {
        store.gc_unreferenced(|_| true).unwrap();
        for bytes in [PAYLOAD, b"names", NAMES] {
            assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
        }
    }
}

#[test]
fn resolve_enrichment_cannot_replace_a_live_reader_through_a_substituted_slot_lock() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let original = sample();
    publish(&store, &original).unwrap();
    let reader = lookup(&store).outcome.into_stored().unwrap();
    substitute(&store, &original, "lock");
    let mut staged = stage(&store);
    let mut enriched = original.clone();
    stage_names(&mut staged, &mut enriched);
    assert!(
        matches!(staged.commit(&enriched, || Ok(true)), Err(CrabinaryError::Io { source, .. })
        if source.kind() == io::ErrorKind::WouldBlock)
    );
    assert_eq!(
        lookup(&store).outcome.into_stored().unwrap().manifest(),
        &original
    );
    drop(reader);
    assert_eq!(publish_names(&store), enriched);
    assert_eq!(
        lookup(&store).outcome.into_stored().unwrap().manifest(),
        &enriched
    );
}

#[test]
fn pinned_unrelated_archive_does_not_retain_a_lost_successors_companion() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    publish(&store, &sample()).unwrap();
    let successor = successor_with_companion(&store);
    let other = descendant(&store, b"independent", &[]);
    let child = disputed_child(&store, &other);
    substitute(&store, successor.manifest(), "missing");
    drop((successor, other, child));
    for _ in 0..2 {
        store.gc_unreferenced(|_| true).unwrap();
        assert!(!store.blob_path(hash(b"names")).try_exists().unwrap());
        for bytes in [
            PAYLOAD,
            b"conflict",
            b"children",
            b"diverged",
            b"independent",
        ] {
            assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
        }
    }
}

#[test]
fn an_intact_archive_chain_does_not_pin_an_unrelated_generation_or_its_blob() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let archive = |plan: GenerationRequest<'_>, existing: &GenerationManifest, bytes: &[u8]| {
        let mut staged = store.begin_stage(plan).unwrap();
        let mut incoming = existing.clone();
        incoming.artifacts[0].blob_digest = staged.stage_blob_bytes(bytes).unwrap();
        assert!(matches!(
            staged.commit(&incoming, || Ok(true)),
            Err(CrabinaryError::CacheConflict { .. })
        ));
        assert!(
            !store
                .manifest_path(existing.k1, existing.generation_key())
                .try_exists()
                .unwrap()
        );
        incoming
    };

    let parent = sample();
    publish(&store, &parent).unwrap();
    let lease = lookup(&store).outcome.into_stored().unwrap();
    let parents = [&lease];
    let (plan, record) = child(&parents);
    publish_child(&store, plan, &record);
    let other_child = archive(plan, &record, b"diverged");
    drop(lease);
    let other_parent = archive(request(), &parent, b"conflict");

    let mut unrelated = sample();
    unrelated.k1 = hash(b"unrelated");
    let mut staged = store
        .begin_stage(GenerationRequest {
            k1: unrelated.k1,
            ..request()
        })
        .unwrap();
    unrelated.artifacts[0].blob_digest = staged.stage_blob_bytes(b"obsolete").unwrap();
    staged.commit(&unrelated, || Ok(true)).unwrap();
    let path = store.manifest_path(unrelated.k1, unrelated.generation_key());
    let blob = store.blob_path(hash(b"obsolete"));
    assert_eq!(fs::read(&blob).unwrap(), b"obsolete");

    for removed in [1, 0] {
        let report = store.gc_unreferenced(|_| true).unwrap();
        assert_eq!(report.removed_generations, removed);
        assert_eq!(report.removed_blobs, removed);
        assert!(!path.try_exists().unwrap());
        assert!(!blob.try_exists().unwrap());
        for bytes in [PAYLOAD, b"children", b"diverged", b"conflict"] {
            assert_eq!(fs::read(store.blob_path(hash(bytes))).unwrap(), bytes);
        }
    }
    for (old, incoming) in [(&record, &other_child), (&parent, &other_parent)] {
        let pair = fs::read_dir(store.root().join("isolated").join(old.k1.to_string()))
            .unwrap()
            .next()
            .unwrap()
            .unwrap()
            .path();
        for (name, expected) in [("existing.manifest", old), ("incoming.manifest", incoming)] {
            assert_eq!(
                fs::read(pair.join(name)).unwrap(),
                expected.to_bytes().unwrap()
            );
        }
    }
}

#[test]
fn a_shared_predecessor_does_not_prevent_reclaiming_an_independent_obsolete_branch() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    publish(&store, &sample()).unwrap();
    let base = lookup(&store).outcome.into_stored().unwrap();
    let left = descendant(&store, b"left", &[&base]);
    let right = descendant(&store, b"right", &[&base]);
    let leaf = descendant(&store, b"leaf", &[&left, &right]);
    drop(descendant(&store, b"obsolete", &[&base]));
    drop((base, left, right));

    let report = store.gc_unreferenced(|_| true).unwrap();
    assert_eq!(report.removed_generations, 1);
    assert_eq!(lookup(&store).decision, ReuseDecision::CacheHit);
    drop(leaf);
    let report = store.gc_unreferenced(|_| true).unwrap();
    assert_eq!((report.removed_generations, report.retained_blobs), (4, 0));
}

#[test]
fn contract_only_observed_differences_can_name_a_changed_input() {
    for (kind, recorded, observed, changed) in [
        (DepReadKind::SourceFile, Some(hash(b"old")), None, false),
        (DepReadKind::AbsentFile, None, None, false),
        (
            DepReadKind::SourceFile,
            Some(hash(b"old")),
            Some(None),
            true,
        ),
        (
            DepReadKind::AbsentFile,
            None,
            Some(Some(hash(b"new"))),
            true,
        ),
    ] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let mut candidate = sample();
        candidate.read_log = SealedReadLog::from_entries(&[
            DepReadEntry {
                kind: DepReadKind::AbsentFile,
                key: "prefix",
                value_hash: None,
            },
            DepReadEntry {
                kind,
                key: "branch",
                value_hash: recorded,
            },
            DepReadEntry {
                kind: DepReadKind::SourceFile,
                key: "tail",
                value_hash: Some(hash(b"tail")),
            },
        ])
        .unwrap();
        publish(&store, &candidate).unwrap();
        let mut visited = Vec::new();
        let miss = store
            .lookup_k1(request(), &mut |entry: &DepReadEntry<'_>| {
                visited.push(entry.key.to_owned());
                if entry.key == "prefix" {
                    Some(None)
                } else {
                    observed
                }
            })
            .unwrap();
        assert_eq!(visited, ["prefix", "branch"]);
        assert!(matches!(
            miss.outcome,
            ReadOutcome::Rejected(RejectionReason::UnverifiableInput)
        ));
        assert_eq!(
            miss.comparison.as_ref().map(ComparisonLease::manifest),
            Some(&candidate)
        );
        assert_eq!(
            miss.first_changed_input.as_deref(),
            changed.then_some("branch")
        );
        assert_eq!(
            miss.decision,
            if changed {
                ReuseDecision::RecomputedInputChanged
            } else {
                ReuseDecision::RecomputedCacheMiss
            }
        );
    }
}

#[test]
fn contract_retained_comparison_keeps_its_own_unknown_cause() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let first = sample();
    publish(&store, &first).unwrap();
    publish(&store, &later_candidate(&first)).unwrap();
    let miss = store
        .lookup_k1(request(), &mut |entry: &DepReadEntry<'_>| {
            (entry.key == "$WORKSPACE/second").then_some(None)
        })
        .unwrap();
    assert!(matches!(
        miss.outcome,
        ReadOutcome::Rejected(RejectionReason::UnverifiableInput)
    ));
    assert_eq!(
        miss.comparison.as_ref().map(ComparisonLease::manifest),
        Some(&first)
    );
    assert_eq!(miss.first_changed_input, None);
    assert_eq!(miss.decision, ReuseDecision::RecomputedCacheMiss);
}

#[test]
fn only_an_eligible_divergence_can_supply_a_comparison_and_changed_input() {
    let mut shadowed = Vec::new();
    for fault in ["dispute", "artifact"] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let first = sample();
        publish(&store, &first).unwrap();
        let mut second = later_candidate(&first);
        let mut staged = store.begin_stage(request()).unwrap();
        second.artifacts[0].blob_digest = staged.stage_blob_bytes(b"separate").unwrap();
        staged.commit(&second, || Ok(true)).unwrap();
        if fault == "dispute" {
            disagreement(&store, Interruption::SealSync);
        } else {
            substitute(&store, &first, fault);
        }

        for step in 0..=1 {
            let miss = store
                .lookup_k1(request(), &mut |_: &DepReadEntry<'_>| Some(None))
                .unwrap();
            assert!(!miss.outcome.is_stored());
            if miss.comparison.as_ref().map(ComparisonLease::manifest) != Some(&second)
                || miss.first_changed_input.as_deref() != Some("$WORKSPACE/second")
                || miss.decision != ReuseDecision::RecomputedInputChanged
            {
                shadowed.push((fault, step, miss.first_changed_input));
            }
            store.gc_unreferenced(|_| false).unwrap();
        }
    }
    assert!(
        shadowed.is_empty(),
        "lost comparison (fault, step, input): {shadowed:?}"
    );
}

#[test]
fn quarantining_a_symlink_never_follows_it_or_blocks_a_clean_publication() {
    let mut failures = Vec::new();
    for target in ["valid", "absent", "loop"] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        let record = sample();
        publish(&store, &record).unwrap();
        let path = store.manifest_path(record.k1, record.generation_key());
        let backup = store.root().join("valid");
        fs::rename(&path, &backup).unwrap();
        let link = if target == "loop" {
            path.clone()
        } else {
            store.root().join(target)
        };
        std::os::unix::fs::symlink(&link, &path).unwrap();

        let miss = lookup(&store);
        assert_eq!(miss.decision, ReuseDecision::RecomputedCorruptIsolated);
        assert!(!miss.outcome.is_stored());
        assert_eq!(
            fs::read_link(miss.isolated_path.unwrap().join("rejected.manifest")).unwrap(),
            link
        );
        let repaired = matches!(
            publish(&store, &record),
            Ok(PublishOutcome::Published { .. })
        );
        for step in 1..=2 {
            let collected = store.gc_unreferenced(|_| false).is_ok();
            if !repaired || !collected || !lookup(&store).outcome.is_stored() {
                failures.push((target, step, repaired, collected));
            }
        }
        assert_eq!(fs::read(backup).unwrap(), record.to_bytes().unwrap());
    }
    assert!(
        failures.is_empty(),
        "poisoned rejection (target, step, repaired, collected): {failures:?}"
    );
}

fn break_pair(dir: &Path, fault: &str) {
    let old = dir.join("existing.manifest");
    let incoming = dir.join("incoming.manifest");
    match fault {
        "existing" => fs::remove_file(old).unwrap(),
        "incoming" => fs::remove_file(incoming).unwrap(),
        "both" | "decoy" => {
            fs::remove_file(old).unwrap();
            fs::remove_file(incoming).unwrap();
            if fault == "decoy" {
                write_synced_readonly_file(&dir.join("rejected.manifest"), b"unrelated").unwrap();
            }
        }
        "replace" => {
            fs::remove_file(&old).unwrap();
            write_synced_readonly_file(&old, &sample().to_bytes().unwrap()).unwrap();
        }
        "overwrite" => {
            fs::set_permissions(&incoming, fs::Permissions::from_mode(0o644)).unwrap();
            fs::write(&incoming, sample().to_bytes().unwrap()).unwrap();
            fs::set_permissions(incoming, fs::Permissions::from_mode(0o444)).unwrap();
        }
        "unrelated" => {
            fs::remove_file(&old).unwrap();
            write_synced_readonly_file(&old, b"unrelated").unwrap();
        }
        _ => unreachable!(),
    }
}

#[test]
fn loss_or_substitution_after_seal_sync_failure_never_reopens_the_dispute() {
    let mut failures = Vec::new();
    for fault in [
        "existing",
        "incoming",
        "both",
        "decoy",
        "unrelated",
        "replace",
        "overwrite",
    ] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        let parents = [&lease];
        let (plan, record) = child(&parents);
        let mut stage = store.begin_stage(plan).unwrap();
        stage.stage_blob_bytes(b"children").unwrap();
        let pair = disagreement(&store, Interruption::SealSync);
        break_pair(&pair, fault);
        let hit = lookup(&store).outcome.is_stored();
        let comparison = store
            .lookup_k1(request(), &mut |_: &DepReadEntry<'_>| Some(None))
            .unwrap()
            .comparison
            .is_some();
        let committed = !matches!(
            stage.commit_or_degrade(&record, true, || Ok(true)),
            Err(CrabinaryError::InvalidInput { .. })
        );
        let swept = !matches!(
            store.gc_unreferenced(|_| true),
            Err(CrabinaryError::CacheCorrupt { .. })
        );
        if hit || comparison || committed || swept {
            failures.push((fault, hit, comparison, committed, swept));
        }
    }
    assert!(
        failures.is_empty(),
        "(fault, hit, compared, committed, swept) {failures:?}"
    );
}

#[test]
fn legacy_seal_without_valid_identity_cannot_admit_a_reader_or_child() {
    let mut admitted = Vec::new();
    for fault in ["existing", "incoming", "both", "unrelated"] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        let parents = [&lease];
        let (plan, record) = child(&parents);
        let mut stage = store.begin_stage(plan).unwrap();
        stage.stage_blob_bytes(b"children").unwrap();
        let path = store.manifest_path(lease.manifest().k1, lease.gen_key());
        interrupt_conflict(&store, &path);
        let seal = fs::read_dir(path.parent().unwrap())
            .unwrap()
            .map(|e| e.unwrap().path())
            .find(|p| p.is_dir())
            .unwrap();
        break_pair(&seal, fault);
        let hit = lookup(&store).outcome.is_stored();
        let comparison = store
            .lookup_k1(request(), &mut |_: &DepReadEntry<'_>| Some(None))
            .unwrap()
            .comparison
            .is_some();
        let child = stage.commit(&record, || Ok(true));
        if hit || comparison || !matches!(child, Err(CrabinaryError::InvalidInput { .. })) {
            admitted.push(fault);
        }
    }
    assert!(
        admitted.is_empty(),
        "admitted ambiguous seals: {admitted:?}"
    );
}

fn later_candidate(first: &GenerationManifest) -> GenerationManifest {
    let mut second = sample();
    for input in 0_u8..=255 {
        second.read_log = SealedReadLog::from_entries(&[DepReadEntry {
            key: "$WORKSPACE/second",
            kind: DepReadKind::SourceFile,
            value_hash: Some(hash(&[input])),
        }])
        .unwrap();
        if second.generation_key() > first.generation_key() {
            break;
        }
    }
    assert!(second.generation_key() > first.generation_key());
    second
}

#[test]
fn a_disputed_first_record_does_not_shadow_an_independent_matching_candidate() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    let first = sample();
    publish(&store, &first).unwrap();
    let second = later_candidate(&first);
    publish(&store, &second).unwrap();
    disagreement(&store, Interruption::SealSync);
    let hit = store
        .lookup_k1(request(), &mut |entry: &DepReadEntry<'_>| {
            Some(entry.value_hash)
        })
        .unwrap();
    assert_eq!(
        hit.outcome
            .into_stored()
            .as_ref()
            .map(GenerationLease::manifest),
        Some(&second)
    );
}

#[test]
fn an_unidentified_archive_is_not_a_rejection_even_with_a_decoy_file() {
    let store = sandbox();
    let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
    publish(&store, &sample()).unwrap();
    let held = lookup(&store).outcome.into_stored().unwrap();
    let pair = disagreement(&store, Interruption::Archived);
    let legacy = pair
        .parent()
        .unwrap()
        .join(format!("{}-1-1", held.gen_key()));
    fs::rename(&pair, &legacy).unwrap();
    for entry in fs::read_dir(&legacy).unwrap() {
        fs::remove_file(entry.unwrap().path()).unwrap();
    }
    write_synced_readonly_file(&legacy.join("rejected.manifest"), b"decoy").unwrap();
    let result = store.gc_unreferenced(|_| true);
    assert!(
        matches!(result, Err(CrabinaryError::CacheCorrupt { .. })),
        "{result:?}"
    );
    assert_eq!(
        held.read_optional_artifact(&sample().artifacts[0]),
        ReadOutcome::Stored(PAYLOAD.to_vec())
    );
    assert_eq!(
        fs::read(store.blob_path(hash(b"conflict"))).unwrap(),
        b"conflict"
    );
}

#[test]
fn active_reader_gc_cannot_trace_a_different_valid_record_or_lock_in_its_place() {
    let mut lost = Vec::new();
    for fault in ["same-key", "lock"] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let held = lookup(&store).outcome.into_stored().unwrap();
        substitute(&store, held.manifest(), fault);
        for _ in 0..2 {
            let report = store.gc_unreferenced(|_| true).unwrap();
            if report.removed_blobs != 0
                || held.read_optional_artifact(&sample().artifacts[0])
                    != ReadOutcome::Stored(PAYLOAD.to_vec())
            {
                lost.push(fault);
            }
        }
        drop(held);
        assert_eq!(store.gc_unreferenced(|_| true).unwrap().retained_blobs, 0);
    }
    assert!(lost.is_empty(), "reader data swept after: {lost:?}");
}

#[test]
fn incomplete_or_substituted_archives_preserve_both_sides_and_retired_readers() {
    let mut unsafe_sweep = Vec::new();
    for fault in ["both", "decoy", "replace", "overwrite", "unrelated"] {
        let store = sandbox();
        let _cleanup = std::mem::DropGuard::new(store.root(), |p| fs::remove_dir_all(p).unwrap());
        publish(&store, &sample()).unwrap();
        let lease = lookup(&store).outcome.into_stored().unwrap();
        let pair = disagreement(&store, Interruption::Archived);
        break_pair(&pair, fault);
        for _ in 0..2 {
            let result = store.gc_unreferenced(|_| true);
            let held = lease.read_optional_artifact(&sample().artifacts[0]);
            let other = fs::read(store.blob_path(hash(b"conflict"))).ok();
            if !matches!(result, Err(CrabinaryError::CacheCorrupt { .. }))
                || held != ReadOutcome::Stored(PAYLOAD.to_vec())
                || other.as_deref() != Some(b"conflict")
            {
                unsafe_sweep.push(fault);
            }
        }
    }
    assert!(
        unsafe_sweep.is_empty(),
        "unsafe archive sweeps: {unsafe_sweep:?}"
    );
}
