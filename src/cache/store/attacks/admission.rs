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
