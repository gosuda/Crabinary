use super::super::inputs::Options;
use super::super::policy::{
    AdmittedPolicy, CRASH_AFTER_LEDGER_SAVE, CRASH_BEFORE_LEDGER_SAVE, DemandEvent,
    DemandObservation, observe_demand, reclaim_ordinary,
};
use super::super::projection::QUERY_KIND;
use super::store_cases::{lookup_generation, publish_generation};
use super::{Project, Scratch, Test};
use crate::adapter::{ConfigId, SnapshotHash, TrustGrant, UnitId, WorkspaceTrust};
use crate::cache::{CachePolicyKind, CostSample, GenerationStore, PolicySampleLedger};
use crate::execution::{CliCommand, CliRequest};
use std::error::Error;
use std::ffi::OsString;
use std::fs;
use std::path::Path;

fn store_for(p: &Project) -> Result<GenerationStore, Box<dyn Error>> {
    Ok(GenerationStore::open(p.0.join("store"))?)
}

fn observation(
    key: SnapshotHash,
    scope: SnapshotHash,
    event: DemandEvent,
    build_token: u64,
) -> DemandObservation {
    DemandObservation {
        key,
        scope,
        query_kind: QUERY_KIND,
        build_token,
        event,
        stored: matches!(event, DemandEvent::FirstDemand { stored: true }),
        encoded_projection_bytes: 16,
        recompute_cpu_ns: None,
        validate_read_cpu_ns: None,
        maintenance_cpu_ns: 0,
        additional_physical_bytes: None,
    }
}

fn scope_of(
    store: &GenerationStore,
    request: &CliRequest,
    config: ConfigId,
) -> Result<SnapshotHash, Box<dyn Error>> {
    Ok(AdmittedPolicy::from_kind(store, CachePolicyKind::CpuPerByte173, request, config)?.scope())
}

#[test]
fn admission_scope_binds_the_trusted_grant_root() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let config = ConfigId(SnapshotHash::hash_bytes(b"grant-root-config"));
    let request = p.request(CliCommand::Check, &[]);
    let other = p.0.join("other-root");
    fs::create_dir_all(&other)?;
    let mut elsewhere = request.clone();
    elsewhere.trust = WorkspaceTrust::Trusted(TrustGrant::full(other));
    assert_ne!(
        scope_of(&store, &request, config)?,
        scope_of(&store, &elsewhere, config)?
    );
    Ok(())
}

#[test]
fn admission_scope_binds_the_effective_configuration() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let request = p.request(CliCommand::Check, &[]);
    let options = Options::parse(&request)?;
    let release = options.config_id(
        &request,
        [(
            OsString::from("CARGO_PROFILE_DEV_OPT_LEVEL"),
            OsString::from("1"),
        )]
        .into_iter(),
    );
    let plain = options.config_id(&request, std::iter::empty());
    assert_ne!(release, plain);
    assert_ne!(
        scope_of(&store, &request, release)?,
        scope_of(&store, &request, plain)?
    );
    Ok(())
}

#[test]
fn presentation_changes_keep_the_same_demand_window() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let request = p.request(CliCommand::Build, &["--explain-file=a.log"]);
    let other = p.request(CliCommand::Build, &["--explain-file=b.log"]);
    let config = Options::parse(&request)?.config_id(&request, std::iter::empty());
    let changed = Options::parse(&other)?.config_id(&other, std::iter::empty());
    assert_eq!(
        scope_of(&store, &request, config)?,
        scope_of(&store, &other, changed)?
    );
    Ok(())
}

fn measured(key: SnapshotHash, scope: SnapshotHash, token: u64) -> DemandObservation {
    let mut demand = observation(key, scope, DemandEvent::FirstDemand { stored: true }, token);
    demand.recompute_cpu_ns = Some(4_000);
    demand.validate_read_cpu_ns = Some(500);
    demand.additional_physical_bytes = Some(1024);
    demand
}

#[test]
fn unused_hits_and_invalidations_cannot_start_or_credit_a_window() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let key = SnapshotHash::hash_bytes(b"first-validated-demand");
    let scope = SnapshotHash::hash_bytes(b"scope");
    for event in [DemandEvent::Invalidation, DemandEvent::UnusedRequest] {
        let ignored = observe_demand(&store, &observation(key, scope, event, 1))?;
        assert!(!ignored.window_started);
        assert!(!ignored.window_completed);
    }
    let mut first = measured(key, scope, 2);
    first.event = DemandEvent::ValidConsumption;
    let started = observe_demand(&store, &first)?;
    assert!(started.window_started);
    assert!(!started.credited);
    assert!(!observe_demand(&store, &first)?.credited);
    let invalidated = observation(key, scope, DemandEvent::Invalidation, 3);
    let closed = observe_demand(&store, &invalidated)?;
    let sample = closed.sample.ok_or("sample missing")?;
    assert!(sample.expected_uses_h.abs() < f64::EPSILON);
    Ok(())
}

#[test]
fn expiry_counts_distinct_scope_builds_and_credits_the_hundredth() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let key = SnapshotHash::hash_bytes(b"tracked");
    let other = SnapshotHash::hash_bytes(b"other");
    let scope = SnapshotHash::hash_bytes(b"scope");
    observe_demand(&store, &measured(key, scope, 1))?;
    let unrelated = observation(key, other, DemandEvent::UnusedRequest, 200);
    observe_demand(&store, &unrelated)?;
    for token in 2..=100 {
        let unused = observation(other, scope, DemandEvent::UnusedRequest, token);
        observe_demand(&store, &unused)?;
        observe_demand(&store, &unused)?;
    }
    assert!(store.load_policy_ledger()?.bucket(QUERY_KIND, 4).is_none());
    let last = observation(key, scope, DemandEvent::ValidConsumption, 101);
    let closed = observe_demand(&store, &last)?;
    assert!(closed.window_completed && closed.credited);
    let sample = closed.sample.ok_or("missing expired sample")?;
    assert!((sample.expected_uses_h - 1.0).abs() < f64::EPSILON);
    Ok(())
}

#[test]
fn completed_build_replaces_only_the_changed_units_identity() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let request = p.request(CliCommand::Build, &[]);
    let config = super::admitted_config(&request)?;
    let admit =
        || AdmittedPolicy::from_kind(&store, CachePolicyKind::CpuPerByte173, &request, config);
    let a = UnitId(SnapshotHash::hash_bytes(b"a"));
    let b = UnitId(SnapshotHash::hash_bytes(b"b"));
    let old = SnapshotHash::hash_bytes(b"old");
    let new = SnapshotHash::hash_bytes(b"new");
    let stable = SnapshotHash::hash_bytes(b"stable");
    let first = admit()?;
    let scope = first.scope();
    first.stage_demand(a, measured(old, scope, 1))?;
    first.stage_demand(b, measured(stable, scope, 1))?;
    first.complete_build(1)?;
    let canceled = admit()?;
    canceled.stage_demand(a, measured(new, scope, 2))?;
    drop(canceled);
    assert!(store.load_policy_ledger()?.bucket(QUERY_KIND, 4).is_none());
    let second = admit()?;
    second.stage_demand(a, measured(new, scope, 3))?;
    let used = observation(stable, scope, DemandEvent::ValidConsumption, 3);
    second.stage_demand(b, used.clone())?;
    second.stage_demand(b, used)?;
    second.complete_build(3)?;
    let ledger = store.load_policy_ledger()?;
    let bucket = ledger
        .bucket(QUERY_KIND, 4)
        .ok_or("old identity not closed")?;
    assert_eq!(bucket.sample_count, 1);
    assert!(bucket.mean_expected_uses_h.abs() < f64::EPSILON);
    let third = admit()?;
    third.stage_demand(a, observation(old, scope, DemandEvent::UnusedRequest, 4))?;
    third.stage_demand(b, observation(stable, scope, DemandEvent::Invalidation, 4))?;
    third.complete_build(4)?;
    let ledger = store.load_policy_ledger()?;
    let bucket = ledger.bucket(QUERY_KIND, 4).ok_or("samples missing")?;
    assert_eq!(bucket.sample_count, 3);
    assert!((bucket.mean_expected_uses_h - 1.0 / 3.0).abs() < f64::EPSILON);
    Ok(())
}

#[test]
fn admission_requires_eight_profitable_samples_even_with_a_lower_ledger_threshold() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let request = p.request(CliCommand::Build, &[]);
    let config = super::admitted_config(&request)?;
    let mut ledger = PolicySampleLedger::new(1);
    for count in 1..=8 {
        ledger.record_sample(&CostSample {
            query_kind: QUERY_KIND,
            size_bucket: 4,
            expected_uses_h: 2.0,
            recompute_cpu_ns: 4_000,
            validate_read_cpu_ns: 500,
            maintenance_cpu_ns: 1_000,
            extra_physical_bytes_d: 1024,
        });
        store.save_policy_ledger(&ledger)?;
        let policy =
            AdmittedPolicy::from_kind(&store, CachePolicyKind::CpuPerByte173, &request, config)?;
        let (decision, _) =
            policy.decide_demand(SnapshotHash::hash_bytes(b"profitable"), QUERY_KIND, 16)?;
        let expected = if count < 8 {
            CachePolicyKind::Fixed33
        } else {
            CachePolicyKind::CpuPerByte173
        };
        assert_eq!(decision.effective_policy, expected);
        assert_eq!(decision.should_store, count == 8);
        assert!(!policy.decide(QUERY_KIND, 5, 0).should_store);
    }
    Ok(())
}

#[test]
fn reopened_admissions_credit_distinct_builds_but_not_a_shared_completion() -> Test {
    let p = Project::new()?;
    let request = p.request(CliCommand::Build, &[]);
    let config = super::admitted_config(&request)?;
    let admit = || {
        Ok::<_, Box<dyn Error>>(AdmittedPolicy::from_kind(
            &store_for(&p)?,
            CachePolicyKind::CpuPerByte173,
            &request,
            config,
        )?)
    };
    let store = store_for(&p)?;
    let key = SnapshotHash::hash_bytes(b"reused-process");
    let scope = scope_of(&store, &request, config)?;
    let legacy = (u64::from(std::process::id()) << 32) | 1;
    observe_demand(&store, &measured(key, scope, legacy))?;
    let earlier = admit()?;
    let later = admit()?;
    let subscriber = later.clone();
    for policy in [later, subscriber, earlier] {
        let token = policy.build_token();
        let used = observation(key, scope, DemandEvent::ValidConsumption, token);
        policy.stage_demand(UnitId(key), used)?;
        policy.complete_build(token)?;
    }
    for token in 1..=98 {
        let unused = observation(
            key,
            scope,
            DemandEvent::UnusedRequest,
            legacy + token + 1000,
        );
        let outcome = observe_demand(&store, &unused)?;
        assert_eq!(outcome.window_completed, token == 98);
    }
    let ledger = store.load_policy_ledger()?;
    let bucket = ledger
        .bucket(QUERY_KIND, 4)
        .ok_or("window did not expire")?;
    assert_eq!(bucket.sample_count, 1);
    assert!((bucket.mean_expected_uses_h - 2.0).abs() < f64::EPSILON);
    Ok(())
}

#[test]
fn admission_recovers_the_pending_eighth_sample_exactly_once() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let request = p.request(CliCommand::Build, &[]);
    let config = super::admitted_config(&request)?;
    let admit =
        || AdmittedPolicy::from_kind(&store, CachePolicyKind::CpuPerByte173, &request, config);
    let mut ledger = PolicySampleLedger::new(8);
    for _ in 0..7 {
        ledger.record_sample(&CostSample {
            query_kind: QUERY_KIND,
            size_bucket: 4,
            expected_uses_h: 2.0,
            recompute_cpu_ns: 4_000,
            validate_read_cpu_ns: 500,
            maintenance_cpu_ns: 100,
            extra_physical_bytes_d: 1024,
        });
    }
    store.save_policy_ledger(&ledger)?;
    let frozen = admit()?;
    let key = SnapshotHash::hash_bytes(b"eighth");
    let scope = frozen.scope();
    observe_demand(&store, &measured(key, scope, 1))?;
    CRASH_BEFORE_LEDGER_SAVE.with(|flag| flag.set(true));
    let closing = observation(key, scope, DemandEvent::Invalidation, 2);
    assert!(observe_demand(&store, &closing).is_err());
    for _ in 0..2 {
        assert!(admit()?.decide(QUERY_KIND, 4, 0).should_store);
        assert!(!frozen.decide(QUERY_KIND, 4, 0).should_store);
        let ledger = store.load_policy_ledger()?;
        let bucket = ledger.bucket(QUERY_KIND, 4).ok_or("missing bucket")?;
        assert_eq!(bucket.sample_count, 8);
    }
    Ok(())
}

#[test]
fn window_finalization_is_not_repeated_after_a_crash_before_window_save() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let key = SnapshotHash::hash_bytes(b"crash-window-key");
    let scope = SnapshotHash::hash_bytes(b"crash-window-scope");
    let mut first = observation(key, scope, DemandEvent::FirstDemand { stored: false }, 1);
    first.recompute_cpu_ns = Some(4_000);
    first.validate_read_cpu_ns = Some(500);
    first.additional_physical_bytes = Some(1024);
    observe_demand(&store, &first)?;
    CRASH_AFTER_LEDGER_SAVE.with(|flag| flag.set(true));
    let crashed = observe_demand(
        &store,
        &observation(key, scope, DemandEvent::Invalidation, 0),
    );
    assert!(crashed.is_err());
    observe_demand(
        &store,
        &observation(key, scope, DemandEvent::Invalidation, 0),
    )?;
    let count = store
        .load_policy_ledger()?
        .bucket(QUERY_KIND, 4)
        .map_or(0, |bucket| bucket.sample_count);
    assert_eq!(count, 1);
    Ok(())
}

#[test]
fn bounded_trace_resumes_across_reopens_and_rechecks_intervening_publications() -> Test {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt, PermissionsExt};

    let p = Project::new()?;
    let store = store_for(&p)?;
    let parent = SnapshotHash::hash_bytes(b"trace-parent");
    let child = SnapshotHash::hash_bytes(b"trace-child");
    let (_, original) = publish_generation(&store, parent, &[], b"still live")?;
    let lease = lookup_generation(&store, parent, &[])?;
    let directory = store.generation_dir(child);
    let mut dirs = fs::DirBuilder::new();
    dirs.recursive(true).mode(0o700).create(&directory)?;
    let mut locks = fs::File::options();
    locks.write(true).create_new(true).mode(0o600);
    for i in 0_u32..300 {
        let key = SnapshotHash::hash_bytes(&i.to_le_bytes());
        dirs.create(store.generation_dir(key))?;
        locks.open(directory.join(format!("{key}.lock")))?;
    }
    let orphan = store.blob_path(SnapshotHash::hash_bytes(b"unreachable"));
    let published = store.blob_path(SnapshotHash::hash_bytes(b"published later"));
    for (path, bytes) in [
        (&orphan, b"unreachable".as_slice()),
        (&published, b"published later".as_slice()),
    ] {
        dirs.create(path.parent().ok_or("missing shard")?)?;
        fs::write(path, bytes)?;
        fs::set_permissions(path, fs::Permissions::from_mode(0o444))?;
    }
    let first = reclaim_ordinary(&store)?;
    assert_eq!(first.removed, 0);
    assert!(orphan.exists());
    publish_generation(&store, child, &[&lease], b"published later")?;
    drop(lease);
    for _ in 0..12 {
        let reopened = store_for(&p)?;
        let active = lookup_generation(&reopened, parent, &[])?;
        let report = reclaim_ordinary(&reopened)?;
        assert!(report.inspected <= 32 && report.removed <= 32);
        assert_eq!(fs::read(reopened.blob_path(original))?, b"still live");
        assert_eq!(fs::read(&published)?, b"published later");
        drop(active);
        if !orphan.exists() {
            break;
        }
    }
    assert!(!orphan.exists(), "bounded tracing never reached the sweep");
    Ok(())
}

#[test]
fn released_predecessor_witness_keeps_core_blob_sweeping_available() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let parent = SnapshotHash::hash_bytes(b"parent");
    let child = SnapshotHash::hash_bytes(b"child");
    let (_, blob) = publish_generation(&store, parent, &[], b"parent output")?;
    let lease = lookup_generation(&store, parent, &[])?;
    publish_generation(&store, child, &[&lease], b"child output")?;
    drop(lease);
    reclaim_ordinary(&store)?;
    let orphan = store
        .blob_path(blob)
        .with_file_name(&child.to_string()[2..]);
    fs::write(&orphan, b"orphan")?;
    let report = store.gc_unreferenced(|_| false)?;
    assert_eq!(report.removed_blobs, 1);
    assert!(!orphan.exists());
    assert!(store.blob_path(blob).is_file());
    Ok(())
}

#[test]
fn quarantine_releases_only_idle_unreferenced_witnesses_and_preserves_evidence() -> Test {
    use std::os::unix::fs::PermissionsExt;

    for referenced in [false, true] {
        let p = Project::new()?;
        let store = store_for(&p)?;
        let key = SnapshotHash::hash_bytes(b"quarantined");
        let (generation, digest) = publish_generation(&store, key, &[], b"original")?;
        let manifest = store.manifest_path(key, generation);
        let bytes = fs::read(&manifest)?;
        let pin = SnapshotHash::hash_bytes(&bytes);
        let witness = manifest.with_extension(format!("{pin}.lease"));
        let lease = lookup_generation(&store, key, &[])?;
        if referenced {
            let child = SnapshotHash::hash_bytes(b"dependent");
            publish_generation(&store, child, &[&lease], b"dependent output")?;
        }
        drop(lease);
        let damaged = store.blob_path(digest);
        fs::remove_file(&damaged)?;
        fs::write(&damaged, b"corrupted")?;
        fs::set_permissions(&damaged, fs::Permissions::from_mode(0o444))?;
        assert!(lookup_generation(&store, key, &[]).is_err());
        assert!(!manifest.exists());
        let archive = fs::read_dir(store.root().join("isolated").join(key.to_string()))?
            .next()
            .transpose()?
            .ok_or("missing quarantine")?
            .path()
            .join("rejected.manifest");
        assert_eq!(fs::read(&archive)?, bytes);
        let orphan = damaged.with_file_name(&key.to_string()[2..]);
        fs::write(&orphan, b"orphan")?;
        let reader = fs::File::open(&witness)?;
        reader.lock_shared()?;
        assert_eq!(reclaim_ordinary(&store)?.removed, 0);
        assert!(witness.exists() && orphan.exists());
        drop(reader);
        let report = reclaim_ordinary(&store)?;
        assert_eq!(report.removed_transients, usize::from(!referenced));
        assert_eq!(report.removed_blobs, usize::from(!referenced));
        assert_eq!(witness.exists(), referenced);
        assert_eq!(orphan.exists(), referenced);
        assert_eq!(fs::read(&archive)?, bytes);
        assert_eq!(fs::read(&damaged)?, b"corrupted");
    }
    Ok(())
}

#[test]
fn unfinished_enrichment_keeps_the_released_digest_witness() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let key = SnapshotHash::hash_bytes(b"enrichment");
    let (generation, _) = publish_generation(&store, key, &[], b"original")?;
    drop(lookup_generation(&store, key, &[])?);
    let manifest = store.manifest_path(key, generation);
    let digest = SnapshotHash::hash_bytes(&fs::read(&manifest)?);
    let witness = manifest.with_extension(format!("{digest}.lease"));
    assert!(witness.is_file());
    fs::create_dir(manifest.with_extension("enrich"))?;
    reclaim_ordinary(&store)?;
    assert!(witness.is_file());
    Ok(())
}

#[test]
fn reclaim_tolerates_lease_entries_that_are_directories() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let k1 = SnapshotHash::hash_bytes(b"lease-dir-k1");
    let gen_key = SnapshotHash::hash_bytes(b"lease-dir-gen");
    let dir = store.generation_dir(k1);
    fs::create_dir_all(&dir)?;
    fs::create_dir(dir.join(format!("{gen_key}.{gen_key}.lease")))?;
    reclaim_ordinary(&store)?;
    Ok(())
}

#[test]
fn reclaim_keeps_blobs_protected_by_enrichment_journals() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let k1 = SnapshotHash::hash_bytes(b"journal-k1");
    let gen_key = SnapshotHash::hash_bytes(b"journal-gen");
    let journal = store.generation_dir(k1).join(format!("{gen_key}.enrich"));
    fs::create_dir_all(&journal)?;
    fs::write(journal.join("covering"), b"journal-manifest")?;
    let bytes = b"pending-witness-blob";
    let blob = store.blob_path(SnapshotHash::hash_bytes(bytes));
    fs::create_dir_all(blob.parent().ok_or("blob path has no shard")?)?;
    fs::write(&blob, bytes)?;
    let report = reclaim_ordinary(&store)?;
    assert!(blob.exists(), "{report:?}");
    Ok(())
}

#[test]
fn frozen_demand_log_does_not_mix_an_eighth_sample_with_fixed_fallback() -> Test {
    let Ok(log) = std::env::var("CRABINARY_FROZEN_LOG_TEST") else {
        let scratch = Scratch::new()?;
        fs::create_dir_all(&scratch.0)?;
        let log = scratch.0.join("frozen.log");
        let result = std::process::Command::new(std::env::current_exe()?)
            .arg("--exact")
            .arg(
                concat!(
                    module_path!(),
                    "::frozen_demand_log_does_not_mix_an_eighth_sample_with_fixed_fallback"
                )
                .split_once("::")
                .ok_or("missing crate name")?
                .1,
            )
            .env("CRABINARY_FROZEN_LOG_TEST", &log)
            .env("CRABINARY_POLICY_LOG", &log)
            .status()?;
        assert!(result.success());
        let records = policy_records(&log)?;
        assert_eq!(records.len(), 2);
        assert_eq!(
            (records[0][3].as_str(), records[0][8].as_str()),
            ("33", "7")
        );
        assert_eq!(
            (records[1][3].as_str(), records[1][8].as_str()),
            ("173", "8")
        );
        return Ok(());
    };
    let p = Project::new()?;
    let store = store_for(&p)?;
    let request = p.request(CliCommand::Build, &[]);
    let config = super::admitted_config(&request)?;
    let admit =
        || AdmittedPolicy::from_kind(&store, CachePolicyKind::CpuPerByte173, &request, config);
    let mut ledger = PolicySampleLedger::default();
    let sample = CostSample {
        query_kind: QUERY_KIND,
        size_bucket: 4,
        expected_uses_h: 2.0,
        recompute_cpu_ns: 4_000,
        validate_read_cpu_ns: 500,
        maintenance_cpu_ns: 1_000,
        extra_physical_bytes_d: 4_096,
    };
    for _ in 0..7 {
        ledger.record_sample(&sample);
    }
    store.save_policy_ledger(&ledger)?;
    let frozen = admit()?;
    ledger.record_sample(&sample);
    store.save_policy_ledger(&ledger)?;
    let key = SnapshotHash::hash_bytes(log.as_bytes());
    assert!(!frozen.decide_demand(key, QUERY_KIND, 16)?.0.should_store);
    assert!(admit()?.decide_demand(key, QUERY_KIND, 16)?.0.should_store);
    Ok(())
}

#[test]
fn real_queue_ranks_frozen_net_cpu_by_incremental_bytes_in_both_orders() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let request = p.request(CliCommand::Build, &[]);
    let config = super::admitted_config(&request)?;
    let mut ledger = PolicySampleLedger::default();
    for (bucket, maintenance, count) in [(4, 1_000, 8), (5, 3_000, 16)] {
        for _ in 0..count {
            ledger.record_sample(&CostSample {
                query_kind: QUERY_KIND,
                size_bucket: bucket,
                expected_uses_h: 2.0,
                recompute_cpu_ns: 4_000,
                validate_read_cpu_ns: 500,
                maintenance_cpu_ns: maintenance,
                extra_physical_bytes_d: 4096,
            });
        }
    }
    store.save_policy_ledger(&ledger)?;
    let policy =
        AdmittedPolicy::from_kind(&store, CachePolicyKind::CpuPerByte173, &request, config)?;
    let a = SnapshotHash::hash_bytes(b"a");
    let b = SnapshotHash::hash_bytes(b"b");
    store.save_policy_ledger(&PolicySampleLedger::default())?;
    for (bytes, winner) in [(16_384, b), (4_096, a)] {
        let mut candidates = [(a, 16, bytes), (b, 32, 4_096)];
        for _ in 0..2 {
            for (key, len, cost) in candidates {
                let decision = policy.decide_demand(key, QUERY_KIND, len)?.0;
                assert!(policy.submit_projection(key, decision, len, cost));
            }
            let ranked = policy.drain_optional_publications();
            assert_eq!(ranked.len(), 2);
            assert_eq!(ranked[0].identity, winner);
            candidates.reverse();
        }
    }
    Ok(())
}

#[test]
fn completed_request_reclaims_one_slice_and_resumes_inside_a_single_shard() -> Test {
    let p = Project::new()?;
    let store = store_for(&p)?;
    let request = p.request(CliCommand::Build, &[]);
    let config = super::admitted_config(&request)?;
    let dir = store.root().join("blobs/ab");
    fs::create_dir_all(&dir)?;
    for i in 0..70 {
        fs::write(dir.join(format!("{i:062x}")), b"orphan")?;
    }
    let mut previous = 70;
    for token in 0..8 {
        let policy =
            AdmittedPolicy::from_kind(&store, CachePolicyKind::CpuPerByte173, &request, config)?;
        policy.complete_build(token)?;
        let current = fs::read_dir(&dir)?.count();
        assert!(previous - current <= 32);
        if token == 0 {
            assert!(current < previous);
        }
        previous = current;
        if current == 0 {
            break;
        }
    }
    assert_eq!(previous, 0);
    Ok(())
}

#[test]
fn unseeded_omitted_links_collect_eight_calibrated_samples() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    let log = store.0.join("cold.log");
    for identity in 0..9 {
        fs::write(
            p.0.join("src/main.rs"),
            format!(
                "#[unsafe(no_mangle)]\npub extern \"C\" fn probe_{identity}() -> i32 {{ 7 }}\nfn main() {{ std::process::exit(probe_{identity}() - 7); }}\n"
            ),
        )?;
        let out = run_logged_cli(&p, &store.0, Some("173"), Some(&log))?;
        assert!(
            out.status.success(),
            "{}",
            String::from_utf8_lossy(&out.stderr)
        );
    }
    let records = policy_records(&log)?;
    assert_eq!(records.len(), 9);
    assert!(records.iter().all(|row| row[3] == "33" && row[4] == "omit"));
    assert_eq!(records[8][8], "7");
    let ledger = GenerationStore::open(store.0.clone())?.load_policy_ledger()?;
    let bucket = (0..64)
        .find_map(|size| ledger.bucket(QUERY_KIND, size))
        .ok_or("missing cold-start samples")?;
    assert_eq!(bucket.sample_count, 8);
    assert!(bucket.mean_expected_uses_h.abs() < f64::EPSILON);
    assert!(bucket.sum_validate_read_cpu_ns > 0);
    assert!(bucket.sum_maintenance_cpu_ns > 0);
    assert!(bucket.sum_extra_physical_bytes_d > 0);
    Ok(())
}

#[test]
fn calibration_discounts_only_verified_shared_allocations_and_preserves_omission() -> Test {
    use super::super::projection::{
        ObjectIdentity, ProjectionKey, SymbolOwnership, SymbolProjection,
    };
    use std::os::unix::fs::{MetadataExt, PermissionsExt};

    let p = Project::new()?;
    let store = store_for(&p)?;
    let request = p.request(CliCommand::Build, &[]);
    let policy = AdmittedPolicy::from_kind(
        &store,
        CachePolicyKind::CpuPerByte173,
        &request,
        super::admitted_config(&request)?,
    )?;
    let source = p.0.join("probe.c");
    let output = p.0.join("probe.o");
    fs::write(&source, "int measured(void) { return 1; }")?;
    let status = std::process::Command::new("/usr/bin/cc")
        .args(["-c", "-fno-asynchronous-unwind-tables", "-o"])
        .arg(&output)
        .arg(&source)
        .status()?;
    assert!(status.success());
    let object = fs::read(output)?;
    let key = ProjectionKey::new(
        "test",
        &request.trust,
        SymbolOwnership::default(),
        vec![ObjectIdentity::new("$TARGET/probe.o", &object)?],
    );
    let projection = SymbolProjection::recompute(&key, &[&object])?;
    let k1 = SnapshotHash::hash_bytes(b"original");
    let (generation, _) = publish_generation(&store, k1, &[], &object)?;
    let lease = lookup_generation(&store, k1, &[])?;
    let path = store.manifest_path(k1, generation);
    let original = fs::read(&path)?;
    let measure =
        || policy.measure_projection(&key, &projection, lease.manifest(), "$TARGET/symbols");
    let cold = measure()?;
    assert!(!store.blob_path(projection.digest()).exists());
    let (_, digest) = publish_generation(
        &store,
        SnapshotHash::hash_bytes(b"shared"),
        &[],
        projection.as_bytes(),
    )?;
    let blob = store.blob_path(digest);
    let blocks = fs::metadata(&blob)?.blocks();
    assert!(blocks > 0);
    let shared = measure()?;
    assert_eq!(
        cold.additional_physical_bytes,
        shared.additional_physical_bytes + blocks * 512
    );
    fs::remove_file(&blob)?;
    let mut corrupt = projection.as_bytes().to_vec();
    corrupt[0] ^= 1;
    fs::write(&blob, corrupt)?;
    fs::set_permissions(&blob, fs::Permissions::from_mode(0o444))?;
    assert_eq!(
        measure()?.additional_physical_bytes,
        cold.additional_physical_bytes
    );
    assert_eq!(fs::read(path)?, original);
    Ok(())
}

fn write_probe(p: &Project) -> Result<(), Box<dyn Error>> {
    fs::write(
        p.0.join("src/main.rs"),
        "#[unsafe(no_mangle)]\npub extern \"C\" fn crabinary_probe_symbol() -> i32 { 7 }\nfn main() { std::process::exit(crabinary_probe_symbol() - 7); }\n",
    )?;
    Ok(())
}

fn run_logged_cli(
    p: &Project,
    store: &Path,
    policy: Option<&str>,
    log: Option<&Path>,
) -> Result<std::process::Output, Box<dyn Error>> {
    let cli = super::cli_binary()?;
    let adapter = super::adapter_binary()?;
    let mut command = super::fixture_command(&cli, &p.0);
    command
        .env("CRABINARY_BIN", &cli)
        .env("CRABINARY_ADAPTER_BIN", &adapter)
        .env("CRABINARY_STORE_DIR", store)
        .env_remove("CRABINARY_STORAGE_POLICY")
        .env_remove("CRABINARY_POLICY_LOG");
    if let Some(policy) = policy {
        command.env("CRABINARY_STORAGE_POLICY", policy);
    }
    if let Some(log) = log {
        command.env("CRABINARY_POLICY_LOG", log);
    }
    Ok(command
        .args(["run", "--locked", "--target-dir=target"])
        .output()?)
}

fn policy_records(path: &Path) -> Result<Vec<Vec<String>>, Box<dyn Error>> {
    let text = fs::read_to_string(path)?;
    Ok(text
        .lines()
        .map(|line| line.split('\t').map(str::to_owned).collect())
        .collect())
}

fn is_digest(field: &str) -> bool {
    field.len() == 64 && field.chars().all(|ch| ch.is_ascii_hexdigit())
}

fn remove_link_markers(root: &Path) -> Result<(), Box<dyn Error>> {
    if !root.is_dir() {
        return Ok(());
    }
    for entry in fs::read_dir(root)? {
        let path = entry?.path();
        if path.is_dir() {
            remove_link_markers(&path)?;
        } else if path.file_name().is_some_and(|name| name == "linked") {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

#[test]
fn policy_174_logs_omit_then_admit_with_prior_counts() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    let log = Scratch::new()?;
    let log_path = log.0.join("policy.log");
    fs::create_dir_all(&log.0)?;
    write_probe(&p)?;
    let first = run_logged_cli(&p, &store.0, Some("174"), Some(&log_path))?;
    assert_eq!(
        first.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&first.stderr)
    );
    let records = policy_records(&log_path)?;
    assert_eq!(records.len(), 1, "{records:?}");
    let row = &records[0];
    assert_eq!(row.len(), 10, "{row:?}");
    assert_eq!(row[0], "demand");
    assert!(is_digest(&row[1]), "{row:?}");
    assert_eq!(row[2], "174");
    assert_eq!(row[3], "174");
    assert_eq!(row[4], "omit");
    assert_eq!(row[5], row[1]);
    assert_eq!(row[6], "0");
    assert!(is_digest(&row[7]), "{row:?}");
    assert_eq!(row[8], "0");
    assert_eq!(row[9], "-");
    remove_link_markers(&p.0.join("target"))?;
    let second = run_logged_cli(&p, &store.0, Some("174"), Some(&log_path))?;
    assert_eq!(
        second.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&second.stderr)
    );
    let records = policy_records(&log_path)?;
    assert_eq!(records.len(), 2, "{records:?}");
    let row = &records[1];
    assert_eq!(row[3], "174");
    assert_eq!(row[4], "admit");
    assert_eq!(row[5], records[0][5]);
    assert_eq!(row[6], "1");
    assert_eq!(row[7], records[0][7]);
    Ok(())
}

#[test]
fn policy_33_logs_fixed_omission() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    let log = Scratch::new()?;
    let log_path = log.0.join("policy.log");
    fs::create_dir_all(&log.0)?;
    write_probe(&p)?;
    let output = run_logged_cli(&p, &store.0, Some("33"), Some(&log_path))?;
    assert_eq!(
        output.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&output.stderr)
    );
    let records = policy_records(&log_path)?;
    assert_eq!(records.len(), 1, "{records:?}");
    let row = &records[0];
    assert_eq!(row.len(), 10, "{row:?}");
    assert_eq!(row[0], "demand");
    assert!(is_digest(&row[1]));
    assert_eq!(row[2], "33");
    assert_eq!(row[3], "33");
    assert_eq!(row[4], "omit");
    assert_eq!(row[5], row[1]);
    assert_eq!(row[6], "0");
    assert!(is_digest(&row[7]));
    assert_eq!(row[8], "0");
    assert_eq!(row[9], "-");
    Ok(())
}

#[test]
fn uncacheable_replacement_closes_the_window_before_the_same_projection_returns() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    let log = store.0.join("replacement.log");
    let run = || run_logged_cli(&p, &store.0, Some("173"), Some(&log));
    for completed in 1..=2 {
        write_probe(&p)?;
        remove_link_markers(&p.0.join("target"))?;
        let original = run()?;
        assert!(
            original.status.success(),
            "{}",
            String::from_utf8_lossy(&original.stderr)
        );
        fs::write(
            p.0.join("src/main.rs"),
            r#"fn main() { println!("replacement {}", option_env!("CRABINARY_MISSING_WINDOW_INPUT").is_some()); }"#,
        )?;
        let replacement = run()?;
        assert!(
            replacement.status.success(),
            "{}",
            String::from_utf8_lossy(&replacement.stderr)
        );
        assert_eq!(replacement.stdout, b"replacement false\n");
        let ledger = GenerationStore::open(store.0.clone())?.load_policy_ledger()?;
        let bucket = (0..64)
            .find_map(|size| ledger.bucket(QUERY_KIND, size))
            .ok_or("uncacheable replacement left the original window open")?;
        assert_eq!(bucket.sample_count, completed);
        assert!(bucket.mean_expected_uses_h.abs() < f64::EPSILON);
    }
    let records = policy_records(&log)?;
    assert_eq!(records.len(), 2);
    assert_eq!(records[0][5], records[1][5]);
    assert_eq!(records[1][8], "1");
    Ok(())
}

#[test]
fn policy_173_logs_fallback_then_sample_backed_admission() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    let log = Scratch::new()?;
    let log_path = log.0.join("policy.log");
    fs::create_dir_all(&log.0)?;
    write_probe(&p)?;
    let fallback = run_logged_cli(&p, &store.0, Some("173"), Some(&log_path))?;
    assert_eq!(fallback.status.code(), Some(0));
    let records = policy_records(&log_path)?;
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0][2], "173");
    assert_eq!(records[0][3], "33");
    assert_eq!(records[0][4], "omit");
    assert_eq!(records[0][8], "0");

    let p2 = Project::new()?;
    let store2 = Scratch::new()?;
    let log2 = Scratch::new()?;
    let log2_path = log2.0.join("policy.log");
    fs::create_dir_all(&log2.0)?;
    write_probe(&p2)?;
    let generation = GenerationStore::open(store2.0.clone())?;
    let mut ledger = PolicySampleLedger::new(8);
    for size_bucket in 0..=31 {
        for _ in 0..8 {
            ledger.record_sample(&CostSample {
                query_kind: QUERY_KIND,
                size_bucket,
                expected_uses_h: 2.0,
                recompute_cpu_ns: 4_000_000,
                validate_read_cpu_ns: 500_000,
                maintenance_cpu_ns: 1_000_000,
                extra_physical_bytes_d: 2048,
            });
        }
    }
    generation.save_policy_ledger(&ledger)?;
    let admitted = run_logged_cli(&p2, &store2.0, Some("173"), Some(&log2_path))?;
    assert_eq!(
        admitted.status.code(),
        Some(0),
        "stderr: {}",
        String::from_utf8_lossy(&admitted.stderr)
    );
    let records = policy_records(&log2_path)?;
    assert_eq!(records.len(), 1, "{records:?}");
    assert_eq!(records[0][2], "173");
    assert_eq!(records[0][3], "173");
    assert_eq!(records[0][4], "admit");
    assert_eq!(records[0][6], "0");
    assert_eq!(records[0][8], "8");
    Ok(())
}

#[test]
fn unsupported_policy_is_refused_with_one_record() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    let log = Scratch::new()?;
    let log_path = log.0.join("policy.log");
    fs::create_dir_all(&log.0)?;
    write_probe(&p)?;
    let output = run_logged_cli(&p, &store.0, Some("99"), Some(&log_path))?;
    assert!(!output.status.success());
    assert!(String::from_utf8_lossy(&output.stderr).contains("unsupported storage policy 99"));
    let records = policy_records(&log_path)?;
    assert_eq!(records.len(), 1, "{records:?}");
    let row = &records[0];
    assert_eq!(row.len(), 10, "{row:?}");
    assert_eq!(row[0], "demand");
    assert_eq!(row[1], "-");
    assert_eq!(row[2], "99");
    assert_eq!(row[3], "-");
    assert_eq!(row[4], "refuse");
    assert_eq!(row[5], "-");
    assert_eq!(row[6], "-");
    assert_eq!(row[7], "-");
    assert_eq!(row[8], "-");
    assert_eq!(row[9], "-");
    Ok(())
}

#[test]
fn unset_policy_log_writes_no_file() -> Test {
    let p = Project::new()?;
    let store = Scratch::new()?;
    let log = Scratch::new()?;
    fs::create_dir_all(&log.0)?;
    write_probe(&p)?;
    let output = run_logged_cli(&p, &store.0, Some("33"), None)?;
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(fs::read_dir(&log.0)?.count(), 0);
    Ok(())
}
