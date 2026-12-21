//! Execution-owned storage policy, demand windows, publication ranking and bounded reclamation.

use super::dag::{cpu_ns_since, thread_cpu_time};
use super::projection::{ProjectionKey, QUERY_KIND, SymbolProjection};
use super::{CliCommand, CliRequest, CrabinaryError, Result, invalid};
use crate::adapter::{ArtifactKind, ConfigId, SnapshotHash, UnitId, WorkspaceTrust};
use crate::cache::{
    BuildPolicySnapshot, CachePolicyKind, CostSample, DEFAULT_MIN_POLICY_SAMPLES,
    GenerationManifest, GenerationStore, PolicyDecision, PolicySampleLedger, StoredArtifactEntry,
};
use crate::wire::{WIRE_MAGIC, WIRE_VERSION, WireReader, WireWriter};
use std::collections::{BTreeMap, BTreeSet};
use std::ffi::OsStr;
use std::fs::{self, File};
use std::io::{Seek, SeekFrom, Write};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Mutex, PoisonError};

const STORAGE_POLICY_ENV: &str = "CRABINARY_STORAGE_POLICY";
const POLICY_LOG_ENV: &str = "CRABINARY_POLICY_LOG";
const LEDGER_LOCK_FILE: &str = "policy_ledger.lock";
const OBSERVATIONS_FILE: &str = "policy_observations.bin";
const RECLAIM_STATE_FILE: &str = "policy_reclaim.cursor";
pub(crate) const OBSERVATION_MAGIC: [u8; 4] = *b"CBEO";
pub(crate) const OBSERVATION_VERSION: u32 = 4;
const CHECKSUM_LEN: usize = 32;
const PRIVATE_FILE_MODE: u32 = 0o600;

/// Number of completed saved requests in a `#173` demand window.
pub(crate) const DEMAND_WINDOW_REQUESTS: u32 = 100;
/// Maximum candidate inspections in one ordinary reclamation pass.
pub(crate) const RECLAIM_MAX_INSPECTIONS: usize = 32;
/// Maximum removals in one ordinary reclamation pass.
pub(crate) const RECLAIM_MAX_REMOVALS: usize = 32;

static TEMP_SEQ: AtomicU64 = AtomicU64::new(0);
#[cfg(test)]
thread_local! { pub(crate) static CRASH_AFTER_LEDGER_SAVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
#[cfg(test)]
thread_local! { pub(crate) static CRASH_BEFORE_LEDGER_SAVE: std::cell::Cell<bool> = const { std::cell::Cell::new(false) }; }
#[cfg(test)]
fn injected_crash() -> Result<()> {
    if CRASH_AFTER_LEDGER_SAVE.with(|flag| flag.replace(false)) {
        return Err(invalid("injected crash after policy ledger save"));
    }
    Ok(())
}

/// Frozen storage policy admitted once per request and shared by scheduler and generator work.
#[derive(Clone, Debug)]
pub(crate) struct AdmittedPolicy {
    store: GenerationStore,
    build_token: u64,
    requested: CachePolicyKind,
    snapshot: BuildPolicySnapshot,
    ledger: Arc<PolicySampleLedger>,
    scope: SnapshotHash,
    publications: Arc<PublicationQueue>,
    demands: Arc<Mutex<BuildDemands>>,
}

#[derive(Debug, Default)]
struct BuildDemands {
    observations: BTreeMap<UnitId, DemandObservation>,
    invalidated: BTreeSet<UnitId>,
}

impl AdmittedPolicy {
    /// Reads `CRABINARY_STORAGE_POLICY` and freezes the persisted ledger for one request.
    ///
    /// # Errors
    /// Rejects supplied policy values other than `33`, `173` or `174` and reports ledger load failures.
    pub(crate) fn new(
        store: &GenerationStore,
        request: &CliRequest,
        config_id: ConfigId,
    ) -> Result<Self> {
        let kind = policy_kind_from_env()?;
        Self::from_kind(store, kind, request, config_id)
    }

    /// Freezes the ledger with an explicit policy kind already validated on another transport.
    ///
    /// # Errors
    /// Reports ledger load failures.
    pub(crate) fn from_kind(
        store: &GenerationStore,
        kind: CachePolicyKind,
        request: &CliRequest,
        config_id: ConfigId,
    ) -> Result<Self> {
        let (ledger, build_token) = with_policy_lock(store, || {
            let mut state = load_observation_state(store)?;
            flush_pending(store, &mut state)?;
            let ledger = load_policy_ledger(store)?;
            Ok((ledger, reserve_build_token(store, &state)?))
        })?;
        Ok(Self {
            store: store.clone(),
            build_token,
            requested: kind,
            snapshot: ledger.snapshot_for_build(kind),
            ledger: Arc::new(ledger),
            scope: request_scope(request, config_id),
            publications: Arc::new(PublicationQueue::new()),
            demands: Arc::default(),
        })
    }

    pub(super) const fn build_token(&self) -> u64 {
        self.build_token
    }

    /// Returns the configured policy kind frozen at admission.
    #[must_use]
    pub(crate) const fn kind(&self) -> CachePolicyKind {
        self.snapshot.kind()
    }

    /// Returns the policy kind requested at admission before sample fallback.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "policy accessor exercised by execution policy tests"
        )
    )]
    pub(crate) const fn requested_kind(&self) -> CachePolicyKind {
        self.requested
    }

    /// Returns the frozen `#173` statistics snapshot.
    #[must_use]
    #[cfg_attr(
        not(test),
        expect(
            dead_code,
            reason = "policy accessor exercised by execution policy tests"
        )
    )]
    pub(crate) const fn snapshot(&self) -> &BuildPolicySnapshot {
        &self.snapshot
    }

    /// Returns the workspace, configuration and trust scope bound to this admission.
    #[must_use]
    pub(crate) const fn scope(&self) -> SnapshotHash {
        self.scope
    }

    /// Returns the store this policy belongs to.
    #[must_use]
    pub(crate) const fn store(&self) -> &GenerationStore {
        &self.store
    }

    /// Evaluates one optional query under the frozen policy.
    #[must_use]
    pub(crate) fn decide(
        &self,
        query_kind: &str,
        size_bucket: u8,
        seen_count: u32,
    ) -> PolicyDecision {
        if self.kind() == CachePolicyKind::CpuPerByte173
            && self.ledger.min_samples() < DEFAULT_MIN_POLICY_SAMPLES
            && self
                .ledger
                .bucket(query_kind, size_bucket)
                .is_some_and(|stats| stats.sample_count < DEFAULT_MIN_POLICY_SAMPLES)
        {
            return PolicySampleLedger::default()
                .snapshot_for_build(CachePolicyKind::Fixed33)
                .decide(query_kind, size_bucket, seen_count);
        }
        self.snapshot.decide(query_kind, size_bucket, seen_count)
    }

    /// Reserves one `#174` demand count under the shared ledger lock.
    ///
    /// # Errors
    /// Reports ledger lock, load, or save failures.
    pub(crate) fn reserve_demand(&self, demand_key: SnapshotHash) -> Result<u32> {
        reserve_demand(&self.store, demand_key)
    }

    pub(super) fn stage_demand(&self, unit: UnitId, observation: DemandObservation) -> Result<()> {
        if observation.scope != self.scope || known_query_kind(observation.query_kind).is_none() {
            return Err(invalid("invalid demand scope or query kind"));
        }
        let mut demands = self.demands.lock().unwrap_or_else(PoisonError::into_inner);
        if demands.invalidated.contains(&unit) {
            return Ok(());
        }
        if let Some(previous) = demands.observations.get(&unit) {
            if previous.build_token != observation.build_token || previous.key != observation.key {
                return Err(invalid("inconsistent projection identity in one build"));
            }
            if previous.event == DemandEvent::Invalidation
                || (previous.event != DemandEvent::UnusedRequest
                    && observation.event != DemandEvent::Invalidation)
            {
                return Ok(());
            }
        }
        demands.observations.insert(unit, observation);
        Ok(())
    }

    pub(super) fn invalidate_owner(&self, unit: UnitId) {
        let mut demands = self.demands.lock().unwrap_or_else(PoisonError::into_inner);
        demands.observations.remove(&unit);
        demands.invalidated.insert(unit);
    }

    pub(super) fn complete_build(&self, token: u64) -> Result<()> {
        let mut demands = self.demands.lock().unwrap_or_else(PoisonError::into_inner);
        if (!demands.invalidated.is_empty() && self.build_token != token)
            || demands
                .observations
                .values()
                .any(|demand| demand.build_token != token)
        {
            return Err(invalid("demand does not belong to the completed build"));
        }
        let mut completed = std::mem::take(&mut *demands);
        drop(demands);
        self.reclaim(&mut completed.observations)?;
        complete_request(&self.store, self.scope, token, completed).map(|_| ())
    }

    fn reclaim(&self, demands: &mut BTreeMap<UnitId, DemandObservation>) -> Result<()> {
        let started = thread_cpu_time()?;
        if let Err(error) = reclaim_ordinary(&self.store) {
            eprintln!("warning: failed to reclaim ordinary generations: {error}");
        }
        let mut remaining = cpu_ns_since(started)?;
        let consumed = |item: &DemandObservation| {
            !matches!(
                item.event,
                DemandEvent::UnusedRequest | DemandEvent::Invalidation
            )
        };
        let count = demands.values().filter(|item| consumed(item)).count();
        let mut count = u64::try_from(count).unwrap_or(u64::MAX);
        for item in demands.values_mut().filter(|item| consumed(item)) {
            let share = remaining / count;
            item.maintenance_cpu_ns = item.maintenance_cpu_ns.saturating_add(share);
            remaining -= share;
            count -= 1;
        }
        Ok(())
    }

    /// Returns the admission decision and prior demand count for an optional projection demand.
    ///
    /// # Errors
    /// Reports ledger lock, load, or save failures.
    pub(crate) fn decide_demand(
        &self,
        demand_key: SnapshotHash,
        query_kind: &str,
        encoded_projection_bytes: usize,
    ) -> Result<(PolicyDecision, u32)> {
        let bucket = size_class(encoded_projection_bytes);
        let prior = if self.kind() == CachePolicyKind::SecondRequest174 {
            self.reserve_demand(demand_key)?
        } else {
            self.ledger.seen_count(demand_key)
        };
        let decision = self.decide(query_kind, bucket, prior);
        if policy_log_path().is_some() {
            let samples = self
                .ledger
                .bucket(query_kind, bucket)
                .map_or(0, |stats| stats.sample_count);
            self.log_decision(demand_key, prior, samples, &decision);
        }
        Ok((decision, prior))
    }

    fn log_decision(
        &self,
        demand_key: SnapshotHash,
        prior: u32,
        samples: u32,
        decision: &PolicyDecision,
    ) {
        let requested = policy_label(self.requested);
        let effective = policy_label(decision.effective_policy);
        let choice = if decision.should_store {
            "admit"
        } else {
            "omit"
        };
        let key = demand_key.to_string();
        let window = demand_window_id(demand_key, self.scope);
        append_policy_log(&PolicyLogRecord {
            unit_id: &key,
            requested,
            effective,
            decision: choice,
            projection: Some(demand_key),
            prior: Some(prior),
            window: &window,
            samples: Some(samples),
        });
    }

    /// Removes execution-policy controls from child process environments.
    pub(crate) fn isolate_child_environment(command: &mut Command) {
        command.env_remove(STORAGE_POLICY_ENV);
        command.env_remove(POLICY_LOG_ENV);
    }

    pub(super) fn is_environment_control(key: &str) -> bool {
        matches!(key, STORAGE_POLICY_ENV | POLICY_LOG_ENV)
    }

    pub(super) fn measure_projection(
        &self,
        key: &ProjectionKey,
        projection: &SymbolProjection,
        manifest: &GenerationManifest,
        logical: &str,
    ) -> Result<ProjectionMeasurement> {
        let started = thread_cpu_time()?;
        let bytes = projection.as_bytes();
        let digest = SnapshotHash::hash_bytes(bytes);
        let shared = verified_shared_block(&self.store.blob_path(digest), bytes)?;
        let path = self
            .store
            .manifest_path(manifest.k1, manifest.generation_key());
        let previous = fs::metadata(&path)
            .map_err(|err| CrabinaryError::io_path("stat original manifest", &path, err))?;
        let mut next = manifest.clone();
        let entry = StoredArtifactEntry {
            kind: ArtifactKind::Other,
            logical_path: logical.to_owned(),
            blob_digest: digest,
            byte_len: u64::try_from(bytes.len()).map_err(|_| invalid("projection too large"))?,
            mandatory: false,
            optional_omitted: false,
        };
        if let Some(slot) = next
            .artifacts
            .iter_mut()
            .find(|item| item.logical_path == logical)
        {
            *slot = entry;
        } else {
            next.artifacts.push(entry);
        }
        let index = disposable_file(&self.store, &next.to_bytes()?, |_, blocks| {
            Ok(blocks.saturating_sub(previous.blocks()))
        })?;
        let (value, validate_read_cpu_ns) = disposable_file(&self.store, bytes, |path, blocks| {
            let read_start = thread_cpu_time()?;
            let read = fs::read(path)
                .map_err(|err| CrabinaryError::io_path("read calibration blob", path, err))?;
            if SnapshotHash::hash_bytes(&read) != digest {
                return Err(invalid("calibration blob digest mismatch"));
            }
            let decoded = SymbolProjection::consume(read, key)?;
            let validation = cpu_ns_since(read_start)?;
            if decoded != *projection {
                return Err(invalid("stored calibration does not match projection"));
            }
            Ok((if shared { 0 } else { blocks }, validation))
        })?;
        Ok(ProjectionMeasurement {
            validate_read_cpu_ns,
            maintenance_cpu_ns: cpu_ns_since(started)?.saturating_sub(validate_read_cpu_ns),
            additional_physical_bytes: value.saturating_add(index).saturating_mul(512),
        })
    }

    pub(super) fn submit_projection(
        &self,
        identity: SnapshotHash,
        decision: PolicyDecision,
        encoded_len: usize,
        additional_bytes: u64,
    ) -> bool {
        if !decision.should_store || decision.effective_policy != self.kind() {
            return false;
        }
        let bucket = size_class(encoded_len);
        let priority = match self.kind() {
            CachePolicyKind::Fixed33 => return false,
            CachePolicyKind::SecondRequest174 => decision.priority,
            CachePolicyKind::CpuPerByte173 => {
                let Some(stats) = self.ledger.bucket(QUERY_KIND, bucket) else {
                    return false;
                };
                let total = CostSample {
                    query_kind: QUERY_KIND,
                    size_bucket: bucket,
                    expected_uses_h: stats.mean_expected_uses_h,
                    recompute_cpu_ns: stats.sum_recompute_cpu_ns,
                    validate_read_cpu_ns: stats.sum_validate_read_cpu_ns,
                    maintenance_cpu_ns: stats.sum_maintenance_cpu_ns,
                    extra_physical_bytes_d: additional_bytes,
                };
                total.priority_ns_per_byte() / f64::from(stats.sample_count)
            }
        };
        self.enqueue_publication(PublicationCandidate {
            identity,
            sample: PublicationRank {
                priority,
                extra_physical_bytes_d: additional_bytes,
            },
        })
    }

    /// Submits one optional publication candidate built from its measured cost.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn submit_optional_publication(
        &self,
        identity: SnapshotHash,
        cost: &PublicationCost,
    ) -> bool {
        self.enqueue_publication(PublicationCandidate::from_cost(identity, cost))
    }

    fn enqueue_publication(&self, candidate: PublicationCandidate) -> bool {
        if self.kind() == CachePolicyKind::SecondRequest174 {
            self.publications.submit_second_request(candidate)
        } else {
            self.publications.submit_ranked(candidate)
        }
    }

    /// Drains queued optional publication candidates in descending priority order.
    #[must_use]
    pub(crate) fn drain_optional_publications(&self) -> Vec<PublicationCandidate> {
        if self.kind() == CachePolicyKind::SecondRequest174 {
            self.publications.drain_all()
        } else {
            self.publications.drain_ranked()
        }
    }
}

pub(super) struct ProjectionMeasurement {
    pub(super) validate_read_cpu_ns: u64,
    pub(super) maintenance_cpu_ns: u64,
    pub(super) additional_physical_bytes: u64,
}

fn verified_shared_block(path: &Path, expected: &[u8]) -> Result<bool> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(err) => return Err(CrabinaryError::io_path("stat shared projection", path, err)),
    };
    if !metadata.is_file()
        || metadata.mode() & 0o7777 != 0o444
        || metadata.uid() != rustix::process::geteuid().as_raw()
        || usize::try_from(metadata.len()) != Ok(expected.len())
    {
        return Ok(false);
    }
    let bytes = fs::read(path)
        .map_err(|err| CrabinaryError::io_path("verify shared projection", path, err))?;
    Ok(bytes == expected)
}

fn disposable_file<T>(
    store: &GenerationStore,
    bytes: &[u8],
    inspect: impl FnOnce(&Path, u64) -> Result<T>,
) -> Result<T> {
    let path = locator_temp(&store.root().join("projection.calibration"))?;
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(0o444)
        .open(&path)
        .map_err(|err| CrabinaryError::io_path("create calibration file", &path, err))?;
    let result = file
        .write_all(bytes)
        .and_then(|()| file.sync_all())
        .and_then(|()| file.metadata())
        .map_err(|err| CrabinaryError::io_path("write calibration file", &path, err))
        .and_then(|metadata| inspect(&path, metadata.blocks()));
    drop(file);
    fs::remove_file(&path)
        .map_err(|err| CrabinaryError::io_path("remove calibration file", &path, err))?;
    result
}

fn parse_policy_kind(value: Option<&OsStr>) -> Result<CachePolicyKind> {
    let Some(raw) = value else {
        return Ok(CachePolicyKind::CpuPerByte173);
    };
    let parsed = match raw.to_str() {
        None => Err("CRABINARY_STORAGE_POLICY is not UTF-8".to_owned()),
        Some("33") => Ok(CachePolicyKind::Fixed33),
        Some("173") => Ok(CachePolicyKind::CpuPerByte173),
        Some("174") => Ok(CachePolicyKind::SecondRequest174),
        Some(text) => Err(format!("unsupported storage policy {text}")),
    };
    match parsed {
        Ok(kind) => Ok(kind),
        Err(message) => {
            let requested = escape_field(&raw.to_string_lossy());
            append_policy_log(&PolicyLogRecord {
                unit_id: "-",
                requested: &requested,
                effective: "-",
                decision: "refuse",
                projection: None,
                prior: None,
                window: "-",
                samples: None,
            });
            Err(invalid(message))
        }
    }
}

fn policy_label(kind: CachePolicyKind) -> &'static str {
    match kind {
        CachePolicyKind::Fixed33 => "33",
        CachePolicyKind::CpuPerByte173 => "173",
        CachePolicyKind::SecondRequest174 => "174",
    }
}

fn policy_log_path() -> Option<PathBuf> {
    std::env::var_os(POLICY_LOG_ENV)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
}

fn escape_field(text: &str) -> String {
    let mut out = String::with_capacity(text.len());
    for ch in text.chars() {
        match ch {
            '\\' => out.push_str("\\\\"),
            '\t' => out.push_str("\\t"),
            '\n' => out.push_str("\\n"),
            '\r' => out.push_str("\\r"),
            other => out.push(other),
        }
    }
    out
}

fn demand_window_id(key: SnapshotHash, scope: SnapshotHash) -> String {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"crabinary-policy-window\0");
    hasher.update(key.as_bytes());
    hasher.update(scope.as_bytes());
    SnapshotHash::from_bytes(*hasher.finalize().as_bytes()).to_string()
}

struct PolicyLogRecord<'a> {
    unit_id: &'a str,
    requested: &'a str,
    effective: &'a str,
    decision: &'a str,
    projection: Option<SnapshotHash>,
    prior: Option<u32>,
    window: &'a str,
    samples: Option<u32>,
}

impl PolicyLogRecord<'_> {
    fn render(&self) -> String {
        let projection = self
            .projection
            .map_or_else(|| "-".to_owned(), |value| value.to_string());
        let prior = self
            .prior
            .map_or_else(|| "-".to_owned(), |value| value.to_string());
        let samples = self
            .samples
            .map_or_else(|| "-".to_owned(), |value| value.to_string());
        format!(
            "demand\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t-\n",
            self.unit_id,
            self.requested,
            self.effective,
            self.decision,
            projection,
            prior,
            self.window,
            samples
        )
    }
}

fn append_policy_log(record: &PolicyLogRecord<'_>) {
    let Some(path) = policy_log_path() else {
        return;
    };
    let Ok(mut file) = fs::OpenOptions::new()
        .create(true)
        .append(true)
        .mode(PRIVATE_FILE_MODE)
        .open(&path)
    else {
        return;
    };
    let _ = file.write_all(record.render().as_bytes());
}

/// Parses and validates the requested storage policy from the environment.
///
/// # Errors
/// Rejects non-UTF-8 or unsupported values.
pub(crate) fn policy_kind_from_env() -> Result<CachePolicyKind> {
    parse_policy_kind(std::env::var_os(STORAGE_POLICY_ENV).as_deref())
}

fn request_scope(request: &CliRequest, config_id: ConfigId) -> SnapshotHash {
    let mut hasher = blake3::Hasher::new();
    hasher
        .update(request.workspace_root.as_os_str().as_encoded_bytes())
        .update(&[0]);
    hasher.update(config_id.0.as_bytes());
    match &request.trust {
        WorkspaceTrust::Untrusted => {
            hasher.update(&[0]);
        }
        WorkspaceTrust::Trusted(grant) => {
            hasher.update(&[1, grant.capabilities()]);
            hasher
                .update(grant.workspace_root.as_os_str().as_encoded_bytes())
                .update(&[0]);
        }
    }
    let command = match request.command {
        CliCommand::Check => 0,
        CliCommand::Build => 1,
        CliCommand::Run => 2,
        CliCommand::Test => 3,
        CliCommand::Lsp => 4,
    };
    hasher.update(&[command]);
    SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
}

fn lock_policy_file(store: &GenerationStore) -> Result<File> {
    let path = store.root().join(LEDGER_LOCK_FILE);
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(PRIVATE_FILE_MODE)
        .open(&path)
        .map_err(|err| CrabinaryError::io_path("open policy ledger lock", &path, err))?;
    file.lock()
        .map_err(|err| CrabinaryError::io_path("lock policy ledger", &path, err))?;
    Ok(file)
}

fn with_policy_lock<T>(
    store: &GenerationStore,
    operation: impl FnOnce() -> Result<T>,
) -> Result<T> {
    let file = lock_policy_file(store)?;
    let result = operation();
    let _ = file.unlock();
    result
}

fn reserve_build_token(store: &GenerationStore, state: &ObservationState) -> Result<u64> {
    let path = store.root().join("policy_build.sequence");
    let previous = match fs::read(&path) {
        Ok(bytes) => u64::from_le_bytes(
            bytes
                .try_into()
                .map_err(|_| invalid("invalid policy build sequence"))?,
        ),
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => 0,
        Err(err) => {
            return Err(CrabinaryError::io_path(
                "read policy build sequence",
                &path,
                err,
            ));
        }
    };
    let mut token = previous;
    loop {
        token = token
            .checked_add(1)
            .ok_or_else(|| invalid("policy build sequence exhausted"))?;
        if !state
            .windows
            .values()
            .any(|window| window.seen_requests.contains(&token))
        {
            atomic_save(&path, &token.to_le_bytes())?;
            return Ok(token);
        }
    }
}

fn load_policy_ledger(store: &GenerationStore) -> Result<PolicySampleLedger> {
    match store.load_policy_ledger() {
        Ok(ledger) => Ok(ledger),
        Err(CrabinaryError::CacheCorrupt { .. }) => Ok(PolicySampleLedger::default()),
        Err(err) => Err(err),
    }
}

/// Reserves one `#174` demand count under the exclusive per-store ledger lock.
///
/// # Errors
/// Reports lock, ledger load, or ledger save failures.
pub(crate) fn reserve_demand(store: &GenerationStore, demand_key: SnapshotHash) -> Result<u32> {
    with_policy_lock(store, || {
        let mut ledger = load_policy_ledger(store)?;
        let prior = ledger.observe_request(demand_key);
        store.save_policy_ledger(&ledger)?;
        Ok(prior)
    })
}

/// Computes the `#173` size class `floor(log2(max(1, encoded_bytes)))`.
#[must_use]
pub(crate) fn size_class(encoded_bytes: usize) -> u8 {
    if encoded_bytes <= 1 {
        return 0;
    }
    let bits = usize::BITS - 1 - encoded_bytes.leading_zeros();
    u8::try_from(bits).unwrap_or(u8::MAX)
}

/// Event observed for one optional query demand.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum DemandEvent {
    /// First demand starting a window; `stored` is `true` when the value was stored.
    FirstDemand {
        /// Whether the first demand stored the optional value instead of omitting it.
        stored: bool,
    },
    /// Completed saved request that did not validly consume the value.
    UnusedRequest,
    /// Completed saved request that validly consumed the value once.
    ValidConsumption,
    /// First invalidation closing the window without crediting this request.
    Invalidation,
}

/// Measured demand observation stored in a per-identity window.
#[derive(Clone, Debug)]
pub(crate) struct DemandObservation {
    /// Projection or optional value identity.
    pub key: SnapshotHash,
    /// Workspace, configuration and trust scope.
    pub scope: SnapshotHash,
    /// Optional query kind name.
    pub query_kind: &'static str,
    /// Unique completed-build token for deduplicating use credits.
    pub build_token: u64,
    /// Demand event kind and validity.
    pub event: DemandEvent,
    /// Whether the optional value is stored for this request.
    pub stored: bool,
    /// Encoded projection bytes before compression.
    pub encoded_projection_bytes: usize,
    /// Measured recomputation CPU nanoseconds, when recomputation happened.
    pub recompute_cpu_ns: Option<u64>,
    /// Measured validation and read CPU nanoseconds, when a stored read happened.
    pub validate_read_cpu_ns: Option<u64>,
    /// Measured maintenance CPU nanoseconds including cleanup.
    pub maintenance_cpu_ns: u64,
    /// Measured additional physical bytes, including shared-block index costs.
    pub additional_physical_bytes: Option<u64>,
}

/// Result of observing one demand event.
#[derive(Clone, Debug, Default, PartialEq)]
pub(crate) struct DemandOutcome {
    /// Whether this event started a new demand window.
    pub window_started: bool,
    /// Whether this event credited one valid use.
    pub credited: bool,
    /// Whether this event closed the window.
    pub window_completed: bool,
    /// Completed sample merged into the policy ledger when the window closed.
    pub sample: Option<CostSample>,
}

#[derive(Clone, Debug, PartialEq)]
struct DemandWindow {
    owner: UnitId,
    query_kind: String,
    size_bucket: u8,
    stored_first: bool,
    completed_requests: u32,
    uses_h: u32,
    encoded_projection_bytes: u64,
    recompute_sum_ns: u64,
    recompute_count: u32,
    validate_sum_ns: u64,
    validate_count: u32,
    maintenance_sum_ns: u64,
    additional_physical_bytes: Option<u64>,
    seen_requests: BTreeSet<u64>,
}

#[derive(Clone, Debug, Default, PartialEq)]
struct ObservationState {
    windows: BTreeMap<(SnapshotHash, SnapshotHash), DemandWindow>,
    calibrations: BTreeMap<(String, u8), u64>,
    pending: Option<PendingSample>,
}

#[derive(Clone, Debug, PartialEq)]
struct PendingSample {
    query_kind: String,
    size_bucket: u8,
    expected_uses_h: f64,
    recompute_cpu_ns: u64,
    validate_read_cpu_ns: u64,
    maintenance_cpu_ns: u64,
    extra_physical_bytes_d: u64,
    prior_count: u32,
}

impl PendingSample {
    fn new(store: &GenerationStore, sample: &CostSample) -> Result<Self> {
        let ledger = load_policy_ledger(store)?;
        let prior_count = ledger
            .bucket(sample.query_kind, sample.size_bucket)
            .map_or(0, |bucket| bucket.sample_count);
        Ok(Self {
            query_kind: sample.query_kind.to_owned(),
            size_bucket: sample.size_bucket,
            expected_uses_h: sample.expected_uses_h,
            recompute_cpu_ns: sample.recompute_cpu_ns,
            validate_read_cpu_ns: sample.validate_read_cpu_ns,
            maintenance_cpu_ns: sample.maintenance_cpu_ns,
            extra_physical_bytes_d: sample.extra_physical_bytes_d,
            prior_count,
        })
    }

    fn sample(&self) -> Option<CostSample> {
        Some(CostSample {
            query_kind: known_query_kind(&self.query_kind)?,
            size_bucket: self.size_bucket,
            expected_uses_h: self.expected_uses_h,
            recompute_cpu_ns: self.recompute_cpu_ns,
            validate_read_cpu_ns: self.validate_read_cpu_ns,
            maintenance_cpu_ns: self.maintenance_cpu_ns,
            extra_physical_bytes_d: self.extra_physical_bytes_d,
        })
    }

    fn encode(&self, writer: &mut WireWriter<'_>) -> Result<()> {
        writer.write_str(&self.query_kind)?;
        writer.write_u8(self.size_bucket);
        writer.write_u64(self.expected_uses_h.to_bits());
        writer.write_u64(self.recompute_cpu_ns);
        writer.write_u64(self.validate_read_cpu_ns);
        writer.write_u64(self.maintenance_cpu_ns);
        writer.write_u64(self.extra_physical_bytes_d);
        writer.write_u32(self.prior_count);
        Ok(())
    }

    fn decode(reader: &mut WireReader<'_>) -> Result<Self> {
        Ok(Self {
            query_kind: reader.read_str()?.to_owned(),
            size_bucket: reader.read_u8()?,
            expected_uses_h: f64::from_bits(reader.read_u64()?),
            recompute_cpu_ns: reader.read_u64()?,
            validate_read_cpu_ns: reader.read_u64()?,
            maintenance_cpu_ns: reader.read_u64()?,
            extra_physical_bytes_d: reader.read_u64()?,
            prior_count: reader.read_u32()?,
        })
    }
}

fn record_pending(store: &GenerationStore, pending: &PendingSample) -> Result<()> {
    let mut ledger = load_policy_ledger(store)?;
    if ledger
        .bucket(&pending.query_kind, pending.size_bucket)
        .map_or(0, |bucket| bucket.sample_count)
        > pending.prior_count
    {
        return Ok(());
    }
    if let Some(sample) = pending.sample() {
        ledger.record_sample(&sample);
    }
    store.save_policy_ledger(&ledger)
}

fn flush_pending(store: &GenerationStore, state: &mut ObservationState) -> Result<()> {
    let Some(pending) = state.pending.take() else {
        return Ok(());
    };
    record_pending(store, &pending)?;
    save_observation_state(store, state)
}

fn known_query_kind(name: &str) -> Option<&'static str> {
    match name {
        "optional_symbol_names" => Some(QUERY_KIND),
        "optional_mir_dump" => Some("optional_mir_dump"),
        _ => None,
    }
}

fn observations_path(store: &GenerationStore) -> PathBuf {
    store.root().join(OBSERVATIONS_FILE)
}

fn locator_temp(path: &Path) -> Result<PathBuf> {
    let dir = path
        .parent()
        .ok_or_else(|| invalid("policy file has no parent directory"))?;
    let name = path
        .file_name()
        .and_then(|value| value.to_str())
        .ok_or_else(|| invalid("policy file has invalid name"))?;
    let seq = TEMP_SEQ.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    Ok(dir.join(format!(".{name}.{pid}.{seq}.tmp")))
}

pub(super) fn atomic_save(path: &Path, bytes: &[u8]) -> Result<()> {
    let tmp = locator_temp(path)?;
    let mut file = File::options()
        .write(true)
        .create_new(true)
        .mode(PRIVATE_FILE_MODE)
        .open(&tmp)
        .map_err(|err| CrabinaryError::io_path("create policy temp file", &tmp, err))?;
    let written = file.write_all(bytes).and_then(|()| file.sync_all());
    drop(file);
    if let Err(err) = written {
        let _ = fs::remove_file(&tmp);
        return Err(CrabinaryError::io_path("write policy temp file", &tmp, err));
    }
    if let Err(err) = fs::rename(&tmp, path) {
        let _ = fs::remove_file(&tmp);
        return Err(CrabinaryError::io_path("install policy file", path, err));
    }
    let Some(dir) = path.parent() else {
        return Err(invalid("policy file has no parent directory"));
    };
    let handle = File::open(dir)
        .map_err(|err| CrabinaryError::io_path("open policy directory", dir, err))?;
    handle
        .sync_all()
        .map_err(|err| CrabinaryError::io_path("sync policy directory", dir, err))
}

fn load_observation_state(store: &GenerationStore) -> Result<ObservationState> {
    let path = observations_path(store);
    match fs::read(&path) {
        Ok(bytes) => match ObservationState::decode(&bytes) {
            Ok(state) => Ok(state),
            Err(CrabinaryError::CacheCorrupt { .. }) => Ok(ObservationState::default()),
            Err(err) => Err(err),
        },
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(ObservationState::default()),
        Err(err) => Err(CrabinaryError::io_path(
            "read policy observations",
            &path,
            err,
        )),
    }
}

fn save_observation_state(store: &GenerationStore, state: &ObservationState) -> Result<()> {
    let bytes = state.encode()?;
    atomic_save(&observations_path(store), &bytes)
}

fn apply_costs(window: &mut DemandWindow, observation: &DemandObservation) {
    if let Some(value) = observation.recompute_cpu_ns {
        window.recompute_sum_ns = window.recompute_sum_ns.saturating_add(value);
        window.recompute_count = window.recompute_count.saturating_add(1);
    }
    if let Some(value) = observation.validate_read_cpu_ns {
        window.validate_sum_ns = window.validate_sum_ns.saturating_add(value);
        window.validate_count = window.validate_count.saturating_add(1);
    }
    window.maintenance_sum_ns = window
        .maintenance_sum_ns
        .saturating_add(observation.maintenance_cpu_ns);
    if let Some(value) = observation.additional_physical_bytes {
        window.additional_physical_bytes = Some(
            window
                .additional_physical_bytes
                .map_or(value, |old| old.max(value)),
        );
    }
}

fn new_window(observation: &DemandObservation, owner: UnitId) -> DemandWindow {
    let encoded = u64::try_from(observation.encoded_projection_bytes).unwrap_or(u64::MAX);
    let mut window = DemandWindow {
        owner,
        query_kind: observation.query_kind.to_owned(),
        size_bucket: size_class(observation.encoded_projection_bytes),
        stored_first: observation.stored
            || matches!(observation.event, DemandEvent::FirstDemand { stored: true }),
        completed_requests: 0,
        uses_h: 0,
        encoded_projection_bytes: encoded,
        recompute_sum_ns: 0,
        recompute_count: 0,
        validate_sum_ns: 0,
        validate_count: 0,
        maintenance_sum_ns: 0,
        additional_physical_bytes: None,
        seen_requests: BTreeSet::from([observation.build_token]),
    };
    apply_costs(&mut window, observation);
    window
}

fn finalize_window(
    state: &mut ObservationState,
    key: (SnapshotHash, SnapshotHash),
) -> Option<CostSample> {
    let window = state.windows.remove(&key)?;
    let query_kind = known_query_kind(&window.query_kind)?;
    if window.recompute_count == 0 {
        return None;
    }
    let recompute = window.recompute_sum_ns / u64::from(window.recompute_count);
    let validate = if window.validate_count > 0 {
        window.validate_sum_ns / u64::from(window.validate_count)
    } else {
        *state
            .calibrations
            .get(&(window.query_kind.clone(), window.size_bucket))?
    };
    if window.validate_count > 0 {
        state
            .calibrations
            .insert((window.query_kind.clone(), window.size_bucket), validate);
    }
    let extra = window.additional_physical_bytes?;
    Some(CostSample {
        query_kind,
        size_bucket: window.size_bucket,
        expected_uses_h: f64::from(window.uses_h),
        recompute_cpu_ns: recompute,
        validate_read_cpu_ns: validate,
        maintenance_cpu_ns: window.maintenance_sum_ns,
        extra_physical_bytes_d: extra,
    })
}

fn advance_window(
    state: &mut ObservationState,
    key: (SnapshotHash, SnapshotHash),
    token: u64,
    observation: Option<&DemandObservation>,
) -> DemandOutcome {
    let mut outcome = DemandOutcome::default();
    let Some(window) = state.windows.get_mut(&key) else {
        return outcome;
    };
    if let Some(item) = observation
        && (item.key != key.0 || item.event == DemandEvent::Invalidation)
    {
        if item.key == key.0 {
            window.maintenance_sum_ns = window
                .maintenance_sum_ns
                .saturating_add(item.maintenance_cpu_ns);
        }
    } else {
        if !window.seen_requests.insert(token) {
            return outcome;
        }
        if let Some(item) = observation {
            apply_costs(window, item);
            if item.event != DemandEvent::UnusedRequest {
                window.uses_h = window.uses_h.saturating_add(1);
                outcome.credited = true;
            }
        }
        window.completed_requests = window.completed_requests.saturating_add(1);
        if window.completed_requests < DEMAND_WINDOW_REQUESTS {
            return outcome;
        }
    }
    outcome.window_completed = true;
    outcome.sample = finalize_window(state, key);
    outcome
}

fn commit_sample(
    store: &GenerationStore,
    state: &mut ObservationState,
    sample: &CostSample,
) -> Result<()> {
    state.pending = Some(PendingSample::new(store, sample)?);
    save_observation_state(store, state)?;
    #[cfg(test)]
    if CRASH_BEFORE_LEDGER_SAVE.with(|flag| flag.replace(false)) {
        return Err(invalid("injected crash before policy ledger save"));
    }
    if let Some(pending) = state.pending.take() {
        record_pending(store, &pending)?;
    }
    #[cfg(test)]
    injected_crash()?;
    Ok(())
}

fn complete_request(
    store: &GenerationStore,
    scope: SnapshotHash,
    token: u64,
    completed: BuildDemands,
) -> Result<DemandOutcome> {
    let BuildDemands {
        observations: mut demands,
        invalidated,
    } = completed;
    with_policy_lock(store, || {
        let mut state = load_observation_state(store)?;
        flush_pending(store, &mut state)?;
        let tracked: Vec<_> = state
            .windows
            .iter_mut()
            .filter(|((_, bound), _)| *bound == scope)
            .map(|(&key, window)| {
                if window.owner.0 == scope
                    && let Some((&unit, _)) = demands.iter().find(|(_, item)| item.key == key.0)
                {
                    window.owner = unit;
                }
                (key, window.owner)
            })
            .collect();
        let mut result = DemandOutcome::default();
        let mut changed = !tracked.is_empty();
        for (key, owner) in tracked {
            let item = demands.get(&owner);
            let outcome = if invalidated.contains(&owner) {
                DemandOutcome {
                    window_completed: true,
                    sample: finalize_window(&mut state, key),
                    ..DemandOutcome::default()
                }
            } else {
                advance_window(&mut state, key, token, item)
            };
            if let Some(sample) = outcome.sample {
                commit_sample(store, &mut state, &sample)?;
            }
            if item.is_some_and(|demand| demand.key == key.0) {
                demands.remove(&owner);
                result = outcome;
            }
        }
        for (owner, item) in demands {
            if matches!(
                item.event,
                DemandEvent::UnusedRequest | DemandEvent::Invalidation
            ) {
                continue;
            }
            state
                .windows
                .insert((item.key, scope), new_window(&item, owner));
            changed = true;
            result.window_started = true;
        }
        if changed {
            save_observation_state(store, &state)?;
        }
        Ok(result)
    })
}

#[cfg(test)]
pub(crate) fn observe_demand(
    store: &GenerationStore,
    observation: &DemandObservation,
) -> Result<DemandOutcome> {
    observe_unit_demand(store, UnitId(observation.key), observation.clone())
}

#[cfg(test)]
pub(super) fn observe_unit_demand(
    store: &GenerationStore,
    owner: UnitId,
    observation: DemandObservation,
) -> Result<DemandOutcome> {
    if known_query_kind(observation.query_kind).is_none() {
        return Err(invalid(format!(
            "unsupported policy query kind {}",
            observation.query_kind
        )));
    }
    complete_request(
        store,
        observation.scope,
        observation.build_token,
        BuildDemands {
            observations: BTreeMap::from([(owner, observation)]),
            ..BuildDemands::default()
        },
    )
}

impl ObservationState {
    fn encode(&self) -> Result<Vec<u8>> {
        let mut out = Vec::new();
        let start = out.len();
        {
            let mut writer = WireWriter::new(&mut out);
            writer.write_raw(&WIRE_MAGIC);
            writer.write_raw(&OBSERVATION_MAGIC);
            writer.write_u16(WIRE_VERSION);
            writer.write_u32(OBSERVATION_VERSION);
            writer.write_count(self.windows.len())?;
            for ((identity, scope), window) in &self.windows {
                identity.encode(&mut writer);
                scope.encode(&mut writer);
                encode_window(&mut writer, window)?;
            }
            writer.write_count(self.calibrations.len())?;
            for ((query_kind, bucket), value) in &self.calibrations {
                writer.write_str(query_kind)?;
                writer.write_u8(*bucket);
                writer.write_u64(*value);
            }
            writer.write_u8(u8::from(self.pending.is_some()));
            if let Some(pending) = &self.pending {
                pending.encode(&mut writer)?;
            }
        }
        let digest = SnapshotHash::hash_bytes(&out[start..]);
        WireWriter::new(&mut out).write_raw(digest.as_bytes());
        Ok(out)
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        if bytes.len() <= CHECKSUM_LEN {
            return Err(CrabinaryError::CacheCorrupt {
                digest: SnapshotHash::hash_bytes(bytes).to_string(),
                detail: "policy observations truncated".to_owned(),
            });
        }
        let (payload, checksum) = bytes.split_at(bytes.len() - CHECKSUM_LEN);
        let actual = SnapshotHash::hash_bytes(payload);
        if actual.as_bytes() != checksum {
            return Err(CrabinaryError::CacheCorrupt {
                digest: actual.to_string(),
                detail: "policy observations checksum mismatch".to_owned(),
            });
        }
        let mut reader = WireReader::new(payload);
        let wire_magic = reader.read_array::<4>()?;
        let observation_magic = reader.read_array::<4>()?;
        let wire_version = reader.read_u16()?;
        let format_version = reader.read_u32()?;
        if wire_magic != WIRE_MAGIC
            || observation_magic != OBSERVATION_MAGIC
            || wire_version != WIRE_VERSION
            || format_version != OBSERVATION_VERSION
        {
            return Err(CrabinaryError::CacheCorrupt {
                digest: actual.to_string(),
                detail: "policy observations header mismatch".to_owned(),
            });
        }
        let mut windows = BTreeMap::new();
        let window_count = reader.read_count()?;
        for _ in 0..window_count {
            let identity = SnapshotHash::decode(&mut reader)?;
            let scope = SnapshotHash::decode(&mut reader)?;
            windows.insert((identity, scope), decode_window(&mut reader)?);
        }
        let mut calibrations = BTreeMap::new();
        let calibration_count = reader.read_count()?;
        for _ in 0..calibration_count {
            let query_kind = reader.read_str()?.to_owned();
            let bucket = reader.read_u8()?;
            let value = reader.read_u64()?;
            calibrations.insert((query_kind, bucket), value);
        }
        let pending = if reader.read_u8()? == 0 {
            None
        } else {
            Some(PendingSample::decode(&mut reader)?)
        };
        reader.finish()?;
        Ok(Self {
            windows,
            calibrations,
            pending,
        })
    }
}

fn write_opt_u64(writer: &mut WireWriter<'_>, value: Option<u64>) {
    writer.write_bool(value.is_some());
    if let Some(number) = value {
        writer.write_u64(number);
    }
}

fn read_opt_u64(reader: &mut WireReader<'_>) -> Result<Option<u64>> {
    if reader.read_bool()? {
        Ok(Some(reader.read_u64()?))
    } else {
        Ok(None)
    }
}

fn encode_window(writer: &mut WireWriter<'_>, window: &DemandWindow) -> Result<()> {
    window.owner.0.encode(writer);
    writer.write_str(&window.query_kind)?;
    writer.write_u8(window.size_bucket);
    writer.write_bool(window.stored_first);
    writer.write_u32(window.completed_requests);
    writer.write_u32(window.uses_h);
    writer.write_u64(window.encoded_projection_bytes);
    writer.write_u64(window.recompute_sum_ns);
    writer.write_u32(window.recompute_count);
    writer.write_u64(window.validate_sum_ns);
    writer.write_u32(window.validate_count);
    writer.write_u64(window.maintenance_sum_ns);
    write_opt_u64(writer, window.additional_physical_bytes);
    writer.write_count(window.seen_requests.len())?;
    for token in &window.seen_requests {
        writer.write_u64(*token);
    }
    Ok(())
}

fn decode_window(reader: &mut WireReader<'_>) -> Result<DemandWindow> {
    Ok(DemandWindow {
        owner: UnitId(SnapshotHash::decode(reader)?),
        query_kind: reader.read_str()?.to_owned(),
        size_bucket: reader.read_u8()?,
        stored_first: reader.read_bool()?,
        completed_requests: reader.read_u32()?,
        uses_h: reader.read_u32()?,
        encoded_projection_bytes: reader.read_u64()?,
        recompute_sum_ns: reader.read_u64()?,
        recompute_count: reader.read_u32()?,
        validate_sum_ns: reader.read_u64()?,
        validate_count: reader.read_u32()?,
        maintenance_sum_ns: reader.read_u64()?,
        additional_physical_bytes: read_opt_u64(reader)?,
        seen_requests: {
            let count = reader.read_count()?;
            let mut seen_requests = BTreeSet::new();
            for _ in 0..count {
                seen_requests.insert(reader.read_u64()?);
            }
            seen_requests
        },
    })
}

/// Cost inputs for one optional publication candidate, including shared-block accounting.
#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct PublicationCost {
    /// Optional query kind name.
    pub query_kind: &'static str,
    /// Expected number of valid uses (`H`).
    pub expected_uses_h: f64,
    /// CPU time to recompute the value (`C`).
    pub recompute_cpu_ns: u64,
    /// CPU time to validate and read a stored value once (`V`).
    pub validate_read_cpu_ns: u64,
    /// Total maintenance CPU time (`M`).
    pub maintenance_cpu_ns: u64,
    /// Encoded projection bytes before compression.
    pub encoded_projection_bytes: usize,
    /// Physical bytes of a new value block.
    pub new_block_bytes: u64,
    /// Physical bytes of new index and reference blocks.
    pub index_reference_bytes: u64,
    /// Whether the value block already exists and is shared.
    pub block_already_stored: bool,
}

#[cfg(test)]
impl PublicationCost {
    /// Computes the additional physical bytes charged to this publication.
    #[must_use]
    pub(crate) fn additional_bytes(&self) -> u64 {
        if self.block_already_stored {
            self.index_reference_bytes
        } else {
            self.new_block_bytes
                .saturating_add(self.index_reference_bytes)
        }
    }

    /// Builds the `#173` sample used for priority ranking.
    #[must_use]
    pub(crate) fn sample(&self) -> CostSample {
        CostSample {
            query_kind: self.query_kind,
            size_bucket: size_class(self.encoded_projection_bytes),
            expected_uses_h: self.expected_uses_h,
            recompute_cpu_ns: self.recompute_cpu_ns,
            validate_read_cpu_ns: self.validate_read_cpu_ns,
            maintenance_cpu_ns: self.maintenance_cpu_ns,
            extra_physical_bytes_d: self.additional_bytes(),
        }
    }
}

#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PublicationRank {
    priority: f64,
    pub(crate) extra_physical_bytes_d: u64,
}

/// Ranked candidate for publishing an optional projection.
#[derive(Clone, Debug, PartialEq)]
pub(crate) struct PublicationCandidate {
    /// Optional projection identity.
    pub identity: SnapshotHash,
    /// Cost sample and net priority.
    pub sample: PublicationRank,
}

impl PublicationCandidate {
    /// Creates a candidate from a measured publication cost.
    #[cfg(test)]
    #[must_use]
    pub(crate) fn from_cost(identity: SnapshotHash, cost: &PublicationCost) -> Self {
        let sample = cost.sample();
        Self {
            identity,
            sample: PublicationRank {
                priority: sample.priority_ns_per_byte(),
                extra_physical_bytes_d: sample.extra_physical_bytes_d,
            },
        }
    }

    /// Returns the net CPU saved per additional physical byte.
    #[must_use]
    pub(crate) fn priority(&self) -> f64 {
        self.sample.priority
    }

    /// Returns whether this candidate saves strictly positive net CPU.
    #[must_use]
    pub(crate) fn is_profitable(&self) -> bool {
        self.priority() > 0.0 && self.priority().is_finite()
    }
}

/// Thread-safe publication queue ordering optional candidates by saved CPU per extra byte.
#[derive(Debug, Default)]
pub(crate) struct PublicationQueue {
    inner: Mutex<Vec<PublicationCandidate>>,
}

impl PublicationQueue {
    /// Creates an empty publication queue.
    #[must_use]
    pub(crate) fn new() -> Self {
        Self::default()
    }

    /// Enqueues a candidate, returning whether it was accepted.
    ///
    /// Only profitable candidates are accepted.
    #[must_use]
    pub(crate) fn submit_ranked(&self, candidate: PublicationCandidate) -> bool {
        if !candidate.is_profitable() {
            return false;
        }
        self.enqueue(candidate);
        true
    }

    /// Enqueues a second-request candidate, returning whether it was accepted.
    ///
    /// Second-request candidates are accepted unconditionally.
    #[must_use]
    pub(crate) fn submit_second_request(&self, candidate: PublicationCandidate) -> bool {
        self.enqueue(candidate);
        true
    }

    /// Pushes a candidate onto the queue.
    fn enqueue(&self, candidate: PublicationCandidate) {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        guard.push(candidate);
    }

    /// Drains profitable candidates in descending priority order with
    /// deterministic tie-breaking.
    #[must_use]
    pub(crate) fn drain_ranked(&self) -> Vec<PublicationCandidate> {
        let mut items = self.take_queued();
        items.retain(PublicationCandidate::is_profitable);
        Self::sort_prioritized(&mut items);
        items
    }

    /// Drains all candidates in descending priority order with deterministic
    /// tie-breaking.
    #[must_use]
    pub(crate) fn drain_all(&self) -> Vec<PublicationCandidate> {
        let mut items = self.take_queued();
        Self::sort_prioritized(&mut items);
        items
    }

    /// Removes all queued candidates from the queue.
    fn take_queued(&self) -> Vec<PublicationCandidate> {
        let mut guard = self.inner.lock().unwrap_or_else(PoisonError::into_inner);
        std::mem::take(&mut *guard)
    }

    /// Sorts candidates in descending priority order with deterministic
    /// tie-breaking.
    fn sort_prioritized(items: &mut [PublicationCandidate]) {
        items.sort_by(|left, right| {
            right
                .priority()
                .total_cmp(&left.priority())
                .then_with(|| left.identity.cmp(&right.identity))
        });
    }
}

const MAX_TRACE_ENTRIES: usize = 256;
const MAX_TRACE_BYTES: u64 = 16 * 1024 * 1024;
const RECLAIM_BATCH: usize = RECLAIM_MAX_INSPECTIONS / 2;
const _: () = assert!(RECLAIM_BATCH * 2 <= RECLAIM_MAX_REMOVALS);

#[derive(Default)]
struct ReclaimCursor {
    lease: usize,
    shard: u8,
    offset: u64,
}

impl ReclaimCursor {
    fn load(store: &GenerationStore) -> Self {
        let path = store.root().join(RECLAIM_STATE_FILE);
        let Ok(text) = fs::read_to_string(path) else {
            return Self::default();
        };
        let mut fields = text.split_whitespace();
        Self {
            lease: fields
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or_default(),
            shard: fields
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or_default(),
            offset: fields
                .next()
                .and_then(|v| v.parse().ok())
                .unwrap_or_default(),
        }
    }

    fn save(&self, store: &GenerationStore) -> Result<()> {
        let text = format!("{} {} {}", self.lease, self.shard, self.offset);
        atomic_save(&store.root().join(RECLAIM_STATE_FILE), text.as_bytes())
    }
}

/// Summary of one bounded ordinary reclamation pass.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct OrdinaryReclaimReport {
    /// Candidate inspections charged in this pass.
    pub inspected: usize,
    /// Removals performed in this pass.
    pub removed: usize,
    /// Released transient lease files removed.
    pub removed_transients: usize,
    /// Unreachable blobs removed.
    pub removed_blobs: usize,
    /// Logical bytes unlinked in this pass.
    pub freed_bytes: u64,
    /// Active leases retained.
    pub retained_active_leases: usize,
    /// Blobs retained because they remained reachable or inspected.
    pub retained_blobs: usize,
    /// Generation manifests retained in the store.
    pub retained_generations: usize,
}

fn lock_transaction(store: &GenerationStore) -> Result<File> {
    let path = store.root().join("transaction.lock");
    let file = File::options()
        .read(true)
        .write(true)
        .create(true)
        .truncate(false)
        .mode(PRIVATE_FILE_MODE)
        .open(&path)
        .map_err(|err| CrabinaryError::io_path("open store transaction lock", &path, err))?;
    file.lock()
        .map_err(|err| CrabinaryError::io_path("lock store transaction", &path, err))?;
    Ok(file)
}

#[derive(Default)]
struct Lineage {
    required: bool,
    witnessed: bool,
    mismatched: bool,
}

#[derive(Default)]
struct ReclaimTrace {
    dirs: Vec<(PathBuf, u64)>,
    after: Option<SnapshotHash>,
    more: bool,
    lineage: BTreeMap<SnapshotHash, Lineage>,
    selected_blobs: usize,
    blobs: BTreeSet<SnapshotHash>,
    leases: Vec<PathBuf>,
    lease_count: usize,
    generations: usize,
    cursor: ReclaimCursor,
}

enum TraceStep {
    Complete,
    Resume,
    Retain,
}

impl ReclaimTrace {
    fn begin_partition(&mut self) {
        self.dirs.push((PathBuf::from("generations"), 0));
        self.dirs.push((PathBuf::from("isolated"), 0));
        self.lineage.clear();
        self.more = false;
    }

    fn evidence(&mut self, key: SnapshotHash) -> Option<&mut Lineage> {
        if self.after.is_some_and(|after| key <= after) {
            return None;
        }
        if self.lineage.len() == MAX_TRACE_ENTRIES && !self.lineage.contains_key(&key) {
            self.more = true;
            if self
                .lineage
                .last_key_value()
                .is_some_and(|(&last, _)| key > last)
            {
                return None;
            }
            self.lineage.pop_last();
        }
        Some(self.lineage.entry(key).or_default())
    }

    fn finish_partition(&mut self) -> TraceStep {
        if self
            .lineage
            .values()
            .any(|proof| proof.required && (!proof.witnessed || proof.mismatched))
        {
            return TraceStep::Retain;
        }
        self.leases.retain(|path| {
            lease_identity(path)
                .is_some_and(|(key, _)| self.lineage.get(&key).is_none_or(|proof| !proof.required))
        });
        if !self.more {
            return TraceStep::Complete;
        }
        self.after = self.lineage.last_key_value().map(|(&key, _)| key);
        self.begin_partition();
        TraceStep::Resume
    }

    fn save(&self, store: &GenerationStore) -> Result<()> {
        let mut bytes = Vec::new();
        let mut writer = WireWriter::new(&mut bytes);
        writer.write_raw(b"CBRT1");
        writer.write_count(self.cursor.lease)?;
        writer.write_u8(self.cursor.shard);
        writer.write_u64(self.cursor.offset);
        writer.write_count(self.generations)?;
        writer.write_count(self.lease_count)?;
        writer.write_count(self.selected_blobs)?;
        writer.write_count(self.dirs.len())?;
        for (dir, offset) in &self.dirs {
            writer.write_bytes(dir.as_os_str().as_bytes())?;
            writer.write_u64(*offset);
        }
        writer.write_bool(self.after.is_some());
        if let Some(key) = self.after {
            key.encode(&mut writer);
        }
        writer.write_bool(self.more);
        writer.write_count(self.lineage.len())?;
        for (key, proof) in &self.lineage {
            key.encode(&mut writer);
            writer.write_bool(proof.required);
            writer.write_bool(proof.witnessed);
            writer.write_bool(proof.mismatched);
        }
        writer.write_count(self.blobs.len())?;
        for digest in &self.blobs {
            digest.encode(&mut writer);
        }
        writer.write_count(self.leases.len())?;
        for path in &self.leases {
            writer.write_bytes(path.as_os_str().as_bytes())?;
        }
        let checksum = SnapshotHash::hash_bytes(&bytes);
        bytes.extend_from_slice(checksum.as_bytes());
        atomic_save(&store.reclaim_trace_path(), &bytes)
    }

    fn decode(bytes: &[u8]) -> Result<Self> {
        let (payload, checksum) = bytes.split_at(bytes.len().saturating_sub(CHECKSUM_LEN));
        let mut reader = WireReader::new(payload);
        if SnapshotHash::hash_bytes(payload).as_bytes() != checksum
            || reader.read_array::<5>()? != *b"CBRT1"
        {
            return Err(invalid("invalid generation trace"));
        }
        let mut trace = Self {
            cursor: ReclaimCursor {
                lease: reader.read_count()?,
                shard: reader.read_u8()?,
                offset: reader.read_u64()?,
            },
            generations: reader.read_count()?,
            lease_count: reader.read_count()?,
            selected_blobs: reader.read_count()?,
            ..Self::default()
        };
        for _ in 0..reader.read_count()? {
            let path = PathBuf::from(OsStr::from_bytes(reader.read_bytes()?));
            trace.dirs.push((path, reader.read_u64()?));
        }
        if reader.read_bool()? {
            trace.after = Some(SnapshotHash::decode(&mut reader)?);
        }
        trace.more = reader.read_bool()?;
        for _ in 0..reader.read_count()? {
            let key = SnapshotHash::decode(&mut reader)?;
            trace.lineage.insert(
                key,
                Lineage {
                    required: reader.read_bool()?,
                    witnessed: reader.read_bool()?,
                    mismatched: reader.read_bool()?,
                },
            );
        }
        for _ in 0..reader.read_count()? {
            trace.blobs.insert(SnapshotHash::decode(&mut reader)?);
        }
        for _ in 0..reader.read_count()? {
            trace
                .leases
                .push(PathBuf::from(OsStr::from_bytes(reader.read_bytes()?)));
        }
        reader.finish()?;
        trace.validate()?;
        Ok(trace)
    }

    fn validate(&self) -> Result<()> {
        if self.dirs.is_empty()
            || self.lineage.len() > MAX_TRACE_ENTRIES
            || self.selected_blobs > RECLAIM_BATCH
            || self.blobs.len() > self.selected_blobs
            || self.leases.len() > RECLAIM_BATCH
            || self.leases.iter().any(|path| {
                !path.starts_with("generations")
                    || path.extension() != Some(OsStr::new("lease"))
                    || lease_identity(path).is_none()
            })
            || self
                .dirs
                .iter()
                .map(|(path, _)| path)
                .chain(&self.leases)
                .any(|path| {
                    !path
                        .components()
                        .all(|part| matches!(part, std::path::Component::Normal(_)))
                })
        {
            return Err(invalid("inconsistent generation trace"));
        }
        Ok(())
    }

    fn load(store: &GenerationStore, report: &mut OrdinaryReclaimReport) -> Result<Self> {
        let path = store.reclaim_trace_path();
        match File::open(&path) {
            Ok(file) => {
                use std::io::Read;
                let mut bytes = Vec::new();
                file.take(MAX_TRACE_BYTES)
                    .read_to_end(&mut bytes)
                    .map_err(|err| CrabinaryError::io_path("read generation trace", &path, err))?;
                if let Ok(trace) = Self::decode(&bytes) {
                    return Ok(trace);
                }
                store.discard_reclaim_trace()?;
            }
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
            Err(err) => return Err(CrabinaryError::io_path("read generation trace", path, err)),
        }
        let mut trace = Self {
            cursor: ReclaimCursor::load(store),
            ..Self::default()
        };
        trace.begin_partition();
        select_blobs(store, &mut trace.cursor, &mut trace.blobs, report)?;
        trace.selected_blobs = trace.blobs.len();
        Ok(trace)
    }
}

fn lease_identity(path: &Path) -> Option<(SnapshotHash, SnapshotHash)> {
    let (key, digest) = path.file_stem()?.to_str()?.split_once('.')?;
    Some((
        SnapshotHash::from_hex(key).ok()?,
        SnapshotHash::from_hex(digest).ok()?,
    ))
}

fn idle_lease(lease: &Path) -> Result<Option<File>> {
    let file = match File::open(lease) {
        Ok(file) => file,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(err) => return Err(CrabinaryError::io_path("open generation lease", lease, err)),
    };
    match file.try_lock() {
        Ok(()) => Ok(Some(file)),
        Err(std::fs::TryLockError::WouldBlock) => Ok(None),
        Err(std::fs::TryLockError::Error(err)) => Err(CrabinaryError::io_path(
            "probe generation lease",
            lease,
            err,
        )),
    }
}

#[derive(Clone, Copy)]
enum TraceFile {
    Publication,
    Archive,
    Lease(SnapshotHash, SnapshotHash),
}

impl TraceFile {
    fn classify(relative: &Path) -> Result<Option<Self>> {
        let extension = relative
            .extension()
            .and_then(OsStr::to_str)
            .unwrap_or_default();
        match (relative.starts_with("isolated"), extension) {
            (false, "lease") => {
                let Some((key, digest)) = lease_identity(relative) else {
                    return Err(invalid("unrecognized generation evidence"));
                };
                Ok(Some(Self::Lease(key, digest)))
            }
            (false, "manifest") => Ok(Some(Self::Publication)),
            (true, ext) if ext == "manifest" || ext.eq_ignore_ascii_case("pin") => {
                Ok(Some(Self::Archive))
            }
            (true, _) | (false, "lock") => Ok(None),
            _ => Err(invalid("unrecognized generation evidence")),
        }
    }
}

impl ReclaimTrace {
    fn record_lease(
        &mut self,
        store: &GenerationStore,
        relative: &Path,
        key: SnapshotHash,
        matched: bool,
    ) -> Result<TraceStep> {
        if !matched && idle_lease(&store.root().join(relative))?.is_none() {
            return Ok(TraceStep::Retain);
        }
        if let Some(proof) = self.evidence(key) {
            proof.witnessed |= matched;
            proof.mismatched |= !matched;
        }
        if self.after.is_none() {
            if self.lease_count >= self.cursor.lease && self.leases.len() < RECLAIM_BATCH {
                self.leases.push(relative.to_owned());
            }
            self.lease_count += 1;
        }
        Ok(TraceStep::Complete)
    }

    fn record_manifest(
        &mut self,
        store: &GenerationStore,
        path: &Path,
        kind: TraceFile,
        bytes: &[u8],
    ) -> TraceStep {
        let Ok(manifest) = GenerationManifest::decode(bytes) else {
            return TraceStep::Retain;
        };
        if matches!(kind, TraceFile::Publication) {
            if store.manifest_path(manifest.k1, manifest.generation_key()) != path {
                return TraceStep::Retain;
            }
            if self.after.is_none() {
                self.generations += 1;
            }
        }
        for key in manifest.predecessor_generations {
            if let Some(proof) = self.evidence(key) {
                proof.required = true;
            }
        }
        for artifact in manifest.artifacts {
            if !artifact.optional_omitted {
                self.blobs.remove(&artifact.blob_digest);
            }
        }
        TraceStep::Complete
    }

    fn record(
        &mut self,
        store: &GenerationStore,
        relative: &Path,
        bytes_left: &mut u64,
    ) -> Result<TraceStep> {
        let path = store.root().join(relative);
        let kind = match TraceFile::classify(relative) {
            Ok(Some(kind)) => kind,
            Ok(None) => return Ok(TraceStep::Complete),
            Err(_) => return Ok(TraceStep::Retain),
        };
        let publication;
        let manifest_path = if let TraceFile::Lease(key, _) = kind {
            publication = path.with_file_name(format!("{key}.manifest"));
            &publication
        } else {
            &path
        };
        let meta = match fs::symlink_metadata(manifest_path) {
            Ok(meta) => meta,
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
                if let TraceFile::Lease(key, _) = kind {
                    return self.record_lease(store, relative, key, false);
                }
                return Ok(TraceStep::Retain);
            }
            Err(_) => return Ok(TraceStep::Retain),
        };
        if !meta.is_file() || meta.len() > MAX_TRACE_BYTES {
            return Ok(TraceStep::Retain);
        }
        let Some(left) = bytes_left.checked_sub(meta.len()) else {
            return Ok(TraceStep::Resume);
        };
        *bytes_left = left;
        let Ok(bytes) = fs::read(manifest_path) else {
            return Ok(TraceStep::Retain);
        };
        if let TraceFile::Lease(key, digest) = kind {
            let matched = SnapshotHash::hash_bytes(&bytes) == digest;
            return self.record_lease(store, relative, key, matched);
        }
        Ok(self.record_manifest(store, &path, kind, &bytes))
    }

    fn advance(&mut self, store: &GenerationStore) -> Result<TraceStep> {
        let mut bytes_left = MAX_TRACE_BYTES;
        let mut remaining = MAX_TRACE_ENTRIES;
        let mut buffer = [std::mem::MaybeUninit::uninit(); 4096];
        while let Some((dir, offset)) = self.dirs.pop() {
            let path = store.root().join(&dir);
            let mut file = open_reclaim_dir(&path)?;
            file.seek(SeekFrom::Start(offset)).map_err(|err| {
                CrabinaryError::io_path("resume generation directory", &path, err)
            })?;
            let mut position = offset;
            let mut entries = rustix::fs::RawDir::new(&file, &mut buffer);
            while let Some(entry) = entries.next() {
                let entry = entry.map_err(|err| {
                    CrabinaryError::io_path("read generation entry", &path, err.into())
                })?;
                let name = entry.file_name().to_bytes();
                if name == b"." || name == b".." {
                    continue;
                }
                if remaining == 0 {
                    self.dirs.push((dir, position));
                    return Ok(TraceStep::Resume);
                }
                remaining -= 1;
                let child = dir.join(OsStr::from_bytes(name));
                let full = store.root().join(&child);
                let kind = fs::symlink_metadata(&full)
                    .map_err(|err| CrabinaryError::io_path("stat generation entry", &full, err))?
                    .file_type();
                if kind.is_dir() && (dir == Path::new("generations") || dir.starts_with("isolated"))
                {
                    self.dirs.push((dir, entry.next_entry_cookie()));
                    self.dirs.push((child, 0));
                    break;
                }
                if !kind.is_file() {
                    return Ok(TraceStep::Retain);
                }
                match self.record(store, &child, &mut bytes_left)? {
                    TraceStep::Resume => {
                        self.dirs.push((dir, position));
                        return Ok(TraceStep::Resume);
                    }
                    TraceStep::Retain => return Ok(TraceStep::Retain),
                    TraceStep::Complete => position = entry.next_entry_cookie(),
                }
            }
        }
        Ok(self.finish_partition())
    }
}

fn inspect_lease(path: &Path, report: &mut OrdinaryReclaimReport) -> Result<()> {
    let Some(_lock) = idle_lease(path)? else {
        report.retained_active_leases += 1;
        return Ok(());
    };
    fs::remove_file(path)
        .map_err(|err| CrabinaryError::io_path("remove released lease", path, err))?;
    report.removed += 1;
    report.removed_transients += 1;
    Ok(())
}

fn inspect_blob(path: &Path, report: &mut OrdinaryReclaimReport) -> Result<()> {
    let metadata = match fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
        Err(err) => return Err(CrabinaryError::io_path("stat store blob", path, err)),
    };
    if !metadata.is_file() {
        return Ok(());
    }
    fs::remove_file(path)
        .map_err(|err| CrabinaryError::io_path("remove unreachable blob", path, err))?;
    report.removed += 1;
    report.removed_blobs += 1;
    report.freed_bytes = report.freed_bytes.saturating_add(metadata.len());
    Ok(())
}

fn open_reclaim_dir(path: &Path) -> Result<File> {
    let flags = rustix::fs::OFlags::DIRECTORY
        | rustix::fs::OFlags::NOFOLLOW
        | rustix::fs::OFlags::RDONLY
        | rustix::fs::OFlags::CLOEXEC;
    rustix::fs::open(path, flags, rustix::fs::Mode::empty())
        .map(File::from)
        .map_err(|err| CrabinaryError::io_path("open reclamation directory", path, err.into()))
}

fn select_shard(
    path: &Path,
    cursor: &mut ReclaimCursor,
    blobs: &mut BTreeSet<SnapshotHash>,
    report: &mut OrdinaryReclaimReport,
) -> Result<()> {
    let mut file = open_reclaim_dir(path)?;
    file.seek(SeekFrom::Start(cursor.offset))
        .map_err(|err| CrabinaryError::io_path("resume blob shard", path, err))?;
    let mut buffer = [std::mem::MaybeUninit::uninit(); 4096];
    let mut entries = rustix::fs::RawDir::new(&file, &mut buffer);
    while let Some(entry) = entries.next() {
        let entry =
            entry.map_err(|err| CrabinaryError::io_path("read blob shard", path, err.into()))?;
        cursor.offset = entry.next_entry_cookie();
        let name = entry.file_name().to_bytes();
        if name == b"." || name == b".." {
            continue;
        }
        report.inspected += 1;
        if let Ok(tail) = std::str::from_utf8(name)
            && let Ok(digest) = SnapshotHash::from_hex(&format!("{:02x}{tail}", cursor.shard))
        {
            blobs.insert(digest);
        }
        if report.inspected == RECLAIM_BATCH {
            break;
        }
    }
    Ok(())
}

fn select_blobs(
    store: &GenerationStore,
    cursor: &mut ReclaimCursor,
    blobs: &mut BTreeSet<SnapshotHash>,
    report: &mut OrdinaryReclaimReport,
) -> Result<()> {
    let root = store.root().join("blobs");
    let entries = fs::read_dir(&root)
        .map_err(|err| CrabinaryError::io_path("read blob shards", &root, err))?;
    let mut shards = BTreeSet::new();
    for entry in entries.take(256) {
        let entry = entry.map_err(|err| CrabinaryError::io_path("read shard", &root, err))?;
        let name = entry.file_name();
        let Some(name) = name.to_str() else {
            continue;
        };
        if name.len() == 2
            && name
                .bytes()
                .all(|b| b.is_ascii_hexdigit() && !b.is_ascii_uppercase())
            && let Ok(shard) = u8::from_str_radix(name, 16)
            && entry.file_type().is_ok_and(|kind| kind.is_dir())
        {
            shards.insert(shard);
        }
    }
    let start = cursor.shard;
    for &shard in shards
        .range(start..)
        .chain(shards.range(..start))
        .take(RECLAIM_MAX_INSPECTIONS)
    {
        if cursor.shard != shard {
            cursor.offset = 0;
        }
        cursor.shard = shard;
        select_shard(&root.join(format!("{shard:02x}")), cursor, blobs, report)?;
        if report.inspected >= RECLAIM_BATCH {
            break;
        }
        cursor.shard = shard.wrapping_add(1);
        cursor.offset = 0;
    }
    Ok(())
}

/// Performs one bounded ordinary reclamation pass, retaining manifests, active leases and referenced outputs.
///
/// # Errors
/// Reports store locking, directory, manifest, or removal failures.
pub(crate) fn reclaim_ordinary(store: &GenerationStore) -> Result<OrdinaryReclaimReport> {
    let _transaction = lock_transaction(store)?;
    let mut report = OrdinaryReclaimReport::default();
    let mut trace = ReclaimTrace::load(store, &mut report)?;
    match trace.advance(store)? {
        TraceStep::Resume => {
            trace.save(store)?;
            return Ok(report);
        }
        TraceStep::Retain => {
            store.discard_reclaim_trace()?;
            return Ok(report);
        }
        TraceStep::Complete => store.discard_reclaim_trace()?,
    }
    report.retained_generations = trace.generations;
    report.retained_blobs = trace.selected_blobs.saturating_sub(trace.blobs.len());
    report.inspected = report.inspected.max(trace.blobs.len());
    for path in &trace.leases {
        report.inspected += 1;
        inspect_lease(&store.root().join(path), &mut report)?;
    }
    for digest in trace.blobs {
        inspect_blob(&store.blob_path(digest), &mut report)?;
    }
    trace.cursor.lease = trace.cursor.lease.saturating_add(RECLAIM_BATCH);
    if trace.cursor.lease >= trace.lease_count {
        trace.cursor.lease = 0;
    }
    trace.cursor.save(store)?;
    Ok(report)
}
