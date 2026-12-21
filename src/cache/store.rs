//! Complete generations are named by the plan, ordered reads and exact predecessor lineage.
//! Publication and collection share one transaction lock. Each reader pins both the generation
//! slot and the manifest digest. Resolver callbacks run without the transaction lock.

#[cfg(test)]
mod attacks;
mod conflict;
mod files;
mod gc;
mod publication;
#[cfg(test)]
mod tests;

use rustix::fs::FlockOperation;
use rustix::io::Errno;
use std::collections::HashSet;
use std::env;
use std::fs::{self, File};
use std::io::{self, Read, Seek, Write};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::Ordering;

use crate::adapter::{
    ArtifactKind, CodegenPath, ConfigId, ReadLogView, ReuseDecision, SnapshotHash, UnitId,
};
use crate::cache::manifest::{
    ArtifactView, GenerationManifest, MANIFEST_FORMAT_VERSION, ManifestHeader, ManifestRecord,
    ManifestView, StoredArtifactEntry, is_safe_relative_subpath,
};
use crate::cache::policy::{PolicySampleLedger, ReadOutcome, RejectionReason};
use crate::cache::read_log::{
    DepReadResolver, OrderedValidationOutcome, is_negative_lookup_kind, validate_ordered_view,
};
use crate::error::CrabinaryError;

use conflict::Disputes;
use files::{
    BLOB_MODE, StoreLock, UNIQUE_SEQ, check_private_dir, ensure_private_dir, finish_file, lock,
    materialize, open_immutable, open_lock_file, read_blob, rejection, sync_parent, unique_dir,
    verify_blob, write_synced_readonly_file,
};
pub(super) use files::{replace, temp_sibling_path};

/// Resolves and initializes the default store directory (`CRABINARY_STORE_DIR` -> `XDG_CACHE_HOME` -> `HOME`).
///
/// # Errors
///
/// Returns [`CrabinaryError::InvalidInput`] if no environment home resolves, or [`CrabinaryError::Io`] on creation failure.
pub fn default_store_dir() -> Result<PathBuf, CrabinaryError> {
    resolve_store_dir_from(
        env::var_os("CRABINARY_STORE_DIR"),
        env::var_os("XDG_CACHE_HOME"),
        env::var_os("HOME"),
    )
}

fn resolve_store_dir_from(
    explicit: Option<std::ffi::OsString>,
    xdg: Option<std::ffi::OsString>,
    home: Option<std::ffi::OsString>,
) -> Result<PathBuf, CrabinaryError> {
    let dir = if let Some(explicit) = explicit.filter(|v| !v.is_empty()) {
        PathBuf::from(explicit)
    } else if let Some(xdg) = xdg.filter(|v| !v.is_empty()) {
        PathBuf::from(xdg).join("crabinary").join("store")
    } else if let Some(home) = home.filter(|v| !v.is_empty()) {
        PathBuf::from(home)
            .join(".cache")
            .join("crabinary")
            .join("store")
    } else {
        return Err(CrabinaryError::InvalidInput {
            context: "cache::default_store_dir",
            detail: "CRABINARY_STORE_DIR, XDG_CACHE_HOME, and HOME are all unset".to_owned(),
        });
    };
    ensure_private_dir(&dir)?;
    Ok(dir)
}

/// The planner's independent requirements for both publication and lookup.
/// Required outputs are a minimum; extra emitted companions remain mandatory as recorded.
#[derive(Clone, Copy, Debug)]
pub struct GenerationRequest<'a> {
    /// Plan and toolchain digest, normally from [`crate::cache::compute_k1`].
    pub k1: SnapshotHash,
    /// Effective build unit.
    pub unit_id: UnitId,
    /// Effective compiler settings.
    pub config_id: ConfigId,
    /// Compiler and adapter version.
    pub tool_version: &'a str,
    /// Exact code generation policy, including version and pass mask.
    pub codegen_path: CodegenPath,
    /// At least one immutable output, identified by role and canonical $TARGET-relative path.
    pub required_outputs: &'a [(ArtifactKind, &'a str)],
    /// Successful predecessors in manifest order. A leaf supplies an empty slice.
    pub predecessors: &'a [&'a GenerationLease],
}

fn valid_output(path: &str) -> bool {
    path.strip_prefix("$TARGET/")
        .is_some_and(|suffix| is_safe_relative_subpath(Path::new(suffix)))
}

fn invalid(detail: &'static str) -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "cache generation",
        detail: detail.to_owned(),
    }
}

impl GenerationRequest<'_> {
    fn check(self, store: &GenerationStore) -> Result<(), CrabinaryError> {
        if self.tool_version.is_empty() || self.required_outputs.is_empty() {
            return Err(invalid("missing tool or requested outputs"));
        }
        for (i, (kind, path)) in self.required_outputs.iter().enumerate() {
            if *kind == ArtifactKind::Executable
                || !valid_output(path)
                || self.required_outputs[..i]
                    .iter()
                    .any(|(_, other)| other == path)
            {
                return Err(invalid("invalid or duplicate requested output"));
            }
        }
        if self
            .predecessors
            .iter()
            .any(|lease| lease.evidence.store.root != store.root)
        {
            return Err(invalid("a predecessor belongs to a different store"));
        }
        Ok(())
    }

    fn verify_predecessors(self, disputes: &mut Disputes) -> Result<(), CrabinaryError> {
        for parent in self.predecessors {
            let evidence = &parent.evidence;
            evidence
                .pins
                .verify(&evidence.store, &evidence.manifest, disputes)?;
        }
        Ok(())
    }

    fn parents_available(self, disputes: &mut Disputes) -> Result<bool, CrabinaryError> {
        match self.verify_predecessors(disputes) {
            Ok(()) => Ok(true),
            Err(CrabinaryError::InvalidInput { .. } | CrabinaryError::CacheCorrupt { .. }) => {
                Ok(false)
            }
            Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }

    fn matches(self, m: &GenerationManifest) -> bool {
        m.k1 == self.k1
            && m.unit_id == self.unit_id
            && m.config_id == self.config_id
            && m.tool_version == self.tool_version
            && m.codegen_path == self.codegen_path
            && self.matches_outputs(m)
    }
    fn matches_outputs(self, m: &impl ManifestRecord) -> bool {
        m.predecessors().eq(self
            .predecessors
            .iter()
            .map(|lease| lease.evidence.pins.gen_key.as_bytes()))
            && self.required_outputs.iter().all(|(kind, path)| {
                m.artifacts()
                    .any(|a| a.kind == *kind && a.logical_path == *path && a.mandatory)
            })
    }
}

fn validate_manifest(m: &GenerationManifest) -> Result<(), RejectionReason> {
    if m.format_version != MANIFEST_FORMAT_VERSION {
        return Err(RejectionReason::FormatMismatch);
    }
    validate_contents(
        m.completion_ok,
        &m.tool_version,
        m.read_log.view(),
        m.artifacts(),
    )
}

fn validate_contents<'a>(
    completion_ok: bool,
    tool_version: &str,
    log: ReadLogView<'_>,
    artifacts: impl Iterator<Item = ArtifactView<'a>> + Clone,
) -> Result<(), RejectionReason> {
    if !completion_ok
        || tool_version.is_empty()
        || log.count == 0
        || log.iter().any(|r| {
            r.key.is_empty()
                || r.key.contains('\0')
                || is_negative_lookup_kind(r.kind) != r.value_hash.is_none()
        })
    {
        return Err(RejectionReason::FormatMismatch);
    }
    if !artifacts.clone().any(|a| a.mandatory) {
        return Err(RejectionReason::MissingMandatoryFile);
    }
    let mut names = HashSet::with_capacity(artifacts.size_hint().1.unwrap_or_default());
    for a in artifacts {
        if !valid_output(a.logical_path)
            || !names.insert(a.logical_path)
            || a.kind == ArtifactKind::Executable
        {
            return Err(RejectionReason::FormatMismatch);
        }
        if a.optional_omitted && (a.mandatory || a.byte_len != 0)
            || a.optional_omitted != (a.blob_digest == SnapshotHash::ZERO)
        {
            return Err(RejectionReason::MissingMandatoryFile);
        }
    }
    Ok(())
}

fn same_file(held: &File, path: &Path) -> Result<bool, CrabinaryError> {
    let meta = held
        .metadata()
        .map_err(|err| CrabinaryError::io_path("stat pinned file", path, err))?;
    Ok(manifest_metadata(path)?
        .is_some_and(|named| named.dev() == meta.dev() && named.ino() == meta.ino()))
}

fn lock_current(held: &File, path: &Path) -> Result<bool, CrabinaryError> {
    Ok(same_file(held, path)?
        && files::valid_lock(
            &held
                .metadata()
                .map_err(|err| CrabinaryError::io_path("stat lease", path, err))?,
        ))
}

fn reader_path(manifest: &Path, digest: SnapshotHash) -> PathBuf {
    manifest.with_extension(format!("{digest}.lease"))
}

fn manifest_metadata(path: &Path) -> Result<Option<fs::Metadata>, CrabinaryError> {
    match fs::symlink_metadata(path) {
        Ok(meta) => Ok(Some(meta)),
        Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(None),
        Err(err) => Err(CrabinaryError::io_path("stat disputed manifest", path, err)),
    }
}

#[derive(Debug)]
struct ManifestPin {
    file: File,
    digest: SnapshotHash,
    len: u64,
}

impl ManifestPin {
    fn new(file: File, bytes: &[u8]) -> Self {
        Self {
            file,
            digest: SnapshotHash::hash_bytes(bytes),
            len: bytes.len() as u64,
        }
    }

    fn current(&self, path: &Path) -> Result<bool, CrabinaryError> {
        if !same_file(&self.file, path)? {
            return Ok(false);
        }
        match verify_blob(path, self.digest, self.len) {
            Ok(_) => Ok(true),
            Err(CrabinaryError::CacheCorrupt { .. }) => Ok(false),
            Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
                Ok(false)
            }
            Err(err) => Err(err),
        }
    }
}

enum Eligibility<T> {
    Unrelated,
    Rejected(RejectionReason),
    ParentsUnavailable,
    Pinned(T),
}

#[derive(Debug)]
struct LeasePins {
    lock: StoreLock,
    _reader: StoreLock,
    pin: ManifestPin,
    k1: SnapshotHash,
    gen_key: SnapshotHash,
}

impl LeasePins {
    fn verify(
        &self,
        store: &GenerationStore,
        manifest: &impl ManifestRecord,
        disputes: &mut Disputes,
    ) -> Result<(), CrabinaryError> {
        let k1 = self.k1;
        let path = store.manifest_path(k1, self.gen_key);
        if !lock_current(&self.lock, &store.lock_path(k1, self.gen_key))?
            || !self.pin.current(&path)?
            || disputes.disputed(store, k1, self.gen_key)?
            || !self.pin.matches_enrichment(&path, k1, self.gen_key)?
        {
            return Err(invalid(
                "generation no longer matches the pinned publication",
            ));
        }
        store.verify_artifacts(manifest)
    }
}

/// A pinned artifact set for compiler proof comparison, not evidence of current inputs.
/// This lease cannot materialize outputs or serve as a successful predecessor.
#[must_use]
#[derive(Debug)]
pub struct ComparisonLease {
    pins: LeasePins,
    store: GenerationStore,
    manifest: GenerationManifest,
}

impl ComparisonLease {
    /// The original manifest, including its read log and compiler summaries.
    #[must_use]
    pub const fn manifest(&self) -> &GenerationManifest {
        &self.manifest
    }

    /// Opens a recorded artifact read-only and rewinds the verified descriptor for streaming.
    /// Keep the lease alive while comparing the set. These bytes do not establish current validity.
    ///
    /// # Errors
    /// Rejects omitted, foreign or damaged entries and reports file or seek failures.
    pub fn open_artifact(&self, entry: &StoredArtifactEntry) -> Result<File, CrabinaryError> {
        if entry.optional_omitted || !self.manifest.artifacts.contains(entry) {
            return Err(invalid("artifact is not stored in this lease"));
        }
        let mut file = self.store.verify_artifact(entry)?;
        file.rewind()
            .map_err(|err| CrabinaryError::io("rewind verified artifact", err))?;
        Ok(file)
    }
}

/// A generation whose ordered dependencies and required outputs matched the request.
#[must_use]
#[derive(Debug)]
pub struct GenerationLease {
    evidence: ComparisonLease,
}

impl GenerationLease {
    /// The immutable manifest pinned by this lease.
    #[must_use]
    pub const fn manifest(&self) -> &GenerationManifest {
        &self.evidence.manifest
    }

    /// Generation identity for a dependent's predecessor list.
    #[must_use]
    pub const fn gen_key(&self) -> SnapshotHash {
        self.evidence.pins.gen_key
    }

    /// Reads and authenticates the very bytes returned, without reopening after verification.
    #[must_use]
    pub fn read_optional_artifact(&self, entry: &StoredArtifactEntry) -> ReadOutcome<Vec<u8>> {
        if !self.evidence.manifest.artifacts.contains(entry) {
            return ReadOutcome::Rejected(RejectionReason::MissingMandatoryFile);
        }
        if entry.optional_omitted {
            return ReadOutcome::IntentionallyOmitted;
        }
        let result = self
            .evidence
            .store
            .checked_blob_path(entry.blob_digest)
            .and_then(|path| read_blob(&path, entry.blob_digest, entry.byte_len));
        match result {
            Ok(bytes) => ReadOutcome::Stored(bytes),
            Err(err) => ReadOutcome::Rejected(rejection(&err)),
        }
    }

    /// Installs a pinned entry by hard link, reflink or copy without first unlinking the destination.
    ///
    /// # Errors
    /// Rejects foreign, omitted or damaged entries and reports output I/O failures.
    pub fn materialize_blob(
        &self,
        entry: &StoredArtifactEntry,
        dst: &Path,
    ) -> Result<MaterializeMethod, CrabinaryError> {
        if entry.optional_omitted || !self.evidence.manifest.artifacts.contains(entry) {
            return Err(invalid("artifact is not stored in this lease"));
        }
        let path = self.evidence.store.checked_blob_path(entry.blob_digest)?;
        materialize(&path, dst, Some((entry.blob_digest, entry.byte_len)))
    }
}

/// Lookup classification. Only a stored result grants a reusable generation lease.
#[derive(Debug)]
pub struct LookupResult {
    /// Audit classification for this request.
    pub decision: ReuseDecision,
    /// A verified generation, an incomplete candidate, or the reason for rejection.
    pub outcome: ReadOutcome<GenerationLease>,
    /// An intact candidate for proof comparison only when ordered validation stops early.
    pub comparison: Option<ComparisonLease>,
    /// First observed difference in recorded order, or none if the input could not be verified.
    pub first_changed_input: Option<String>,
    /// Quarantine location, if the rejected generation was unleased.
    pub isolated_path: Option<PathBuf>,
}

impl LookupResult {
    fn with_comparison(mut self, evidence: ComparisonLease, changed: Option<String>) -> Self {
        self.comparison = Some(evidence);
        self.decision = if changed.is_some() {
            ReuseDecision::RecomputedInputChanged
        } else {
            ReuseDecision::RecomputedCacheMiss
        };
        self.first_changed_input = changed;
        self.outcome = ReadOutcome::Rejected(RejectionReason::UnverifiableInput);
        self
    }
}

/// Outcome of committing a [`StagedGeneration`] (`I11`, 4.2.6).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum PublishOutcome {
    /// Generation passed completeness and disk rechecks and was atomically published.
    Published {
        /// Level-1 key of the generation.
        k1: SnapshotHash,
        /// Deterministic generation key.
        gen_key: SnapshotHash,
    },
    /// Identical deterministic outputs were already published by a concurrent writer.
    AlreadyPublished {
        /// Level-1 key of the generation.
        k1: SnapshotHash,
        /// Deterministic generation key.
        gen_key: SnapshotHash,
    },
    /// Saved disk inputs mutated mid-build (`4.2.6`); generation was withheld from current cache.
    InputMutatedNotPublished,
}

/// Outcome of publishing with `6.3` `ENOSPC` / cache-write degradation handling.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CachePublishStatus {
    /// Store publication completed normally.
    Cached(PublishOutcome),
    /// Requested `target/` outputs succeeded, so store write failure degraded to a warning (`6.3`).
    DegradedWarning {
        /// Diagnostic explaining why cache publication was skipped.
        warning: String,
    },
}

/// Filesystem mechanism used to materialize an immutable `0444` blob into `target/`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum MaterializeMethod {
    /// Zero-copy `hard_link` sharing `(st_dev, st_ino)` with the `0444` store blob.
    HardLink,
    /// Kernel `FICLONE` extent-sharing fallback when hard-linking hits `EXDEV` or `EMLINK`.
    Reflink,
    /// Atomic temporary copy and rename fallback when neither hard-link nor reflink applies.
    Copy,
}

/// Summary returned by mark-and-sweep [`GenerationStore::gc_unreferenced`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct GcReport {
    /// Number of obsolete or damaged generation manifests unlinked.
    pub removed_generations: usize,
    /// Number of obsolete generations skipped because an active reader held a shared `flock`.
    pub skipped_active_generations: usize,
    /// Number of unreachable `blobs/*` files unlinked.
    pub removed_blobs: usize,
    /// Number of blobs kept, including those conservatively retained for untraceable leases.
    pub retained_blobs: usize,
    /// Total logical bytes unlinked during blob sweep.
    pub freed_bytes: u64,
}

#[derive(Debug)]
struct StagedBlob {
    digest: SnapshotHash,
    temp_path: PathBuf,
    byte_len: u64,
}

/// A single-use transaction bound to its store, requested outputs and live predecessors.
#[must_use]
#[derive(Debug)]
pub struct StagedGeneration<'a> {
    store: &'a GenerationStore,
    request: GenerationRequest<'a>,
    staging_dir: PathBuf,
    staged_blobs: Vec<StagedBlob>,
}

impl Drop for StagedGeneration<'_> {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.staging_dir);
    }
}

impl StagedGeneration<'_> {
    /// Stages immutable blob bytes into a synced `0444` temporary file and returns its `blake3` digest.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] on write, sync, or permission failure.
    pub fn stage_blob_bytes(&mut self, bytes: &[u8]) -> Result<SnapshotHash, CrabinaryError> {
        let digest = SnapshotHash::hash_bytes(bytes);
        if self.staged_blobs.iter().any(|b| b.digest == digest) {
            return Ok(digest);
        }
        let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp_path = self.staging_dir.join(format!("{seq}.blob"));
        write_synced_readonly_file(&temp_path, bytes)?;
        self.staged_blobs.push(StagedBlob {
            digest,
            temp_path,
            byte_len: bytes.len() as u64,
        });
        Ok(digest)
    }

    /// Streams an immutable build artifact file into a synced `0444` staging blob.
    ///
    /// Rejects [`ArtifactKind::Executable`] because mutable executables must never enter shared `0444` blobs.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::InvalidInput`] for executables or [`CrabinaryError::Io`] on copy failure.
    pub fn stage_artifact_file(
        &mut self,
        kind: ArtifactKind,
        src: &Path,
    ) -> Result<(SnapshotHash, u64), CrabinaryError> {
        if kind == ArtifactKind::Executable {
            return Err(CrabinaryError::InvalidInput {
                context: "cache::StagedGeneration::stage_artifact_file",
                detail: "mutable executables must not be stored as shared 0444 blobs".to_owned(),
            });
        }
        let mut reader = File::open(src)
            .map_err(|err| CrabinaryError::io_path("open artifact for staging", src, err))?;
        let seq = UNIQUE_SEQ.fetch_add(1, Ordering::Relaxed);
        let temp_path = self.staging_dir.join(format!("{seq}.blob"));
        let mut writer = File::options()
            .write(true)
            .create_new(true)
            .open(&temp_path)
            .map_err(|err| CrabinaryError::io_path("create staged blob", &temp_path, err))?;

        let mut hasher = blake3::Hasher::new();
        let mut buf = [0_u8; 16 * 1024];
        let mut total = 0_u64;
        loop {
            let n = reader
                .read(&mut buf)
                .map_err(|err| CrabinaryError::io_path("read artifact for staging", src, err))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
            writer
                .write_all(&buf[..n])
                .map_err(|err| CrabinaryError::io_path("write staged blob", &temp_path, err))?;
            total = total.saturating_add(n as u64);
        }
        finish_file(&writer, &temp_path, BLOB_MODE)?;
        let digest = SnapshotHash::from_bytes(*hasher.finalize().as_bytes());
        if self.staged_blobs.iter().any(|b| b.digest == digest) {
            let _ = fs::remove_file(&temp_path);
        } else {
            self.staged_blobs.push(StagedBlob {
                digest,
                temp_path,
                byte_len: total,
            });
        }
        Ok((digest, total))
    }
}

/// Handle to the local shared artifact store rooted at a mode-`0700` directory.
#[derive(Clone, Debug)]
pub struct GenerationStore {
    root: PathBuf,
}

impl GenerationStore {
    /// Opens or initializes a generation store at `root` with `0700` directory permissions.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] or [`CrabinaryError::InvalidInput`] if directory creation fails.
    pub fn open(root: PathBuf) -> Result<Self, CrabinaryError> {
        ensure_private_dir(&root)?;
        for sub in ["blobs", "generations", "isolated", "staging"] {
            ensure_private_dir(&root.join(sub))?;
        }
        Ok(Self { root })
    }

    /// Returns the filesystem root of the store.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Returns the path to `policy_samples.bin` inside the store root.
    #[must_use]
    pub fn policy_samples_path(&self) -> PathBuf {
        self.root.join("policy_samples.bin")
    }

    /// Loads the persisted [`PolicySampleLedger`] from `policy_samples.bin`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] or [`CrabinaryError::CacheCorrupt`] on failure.
    pub fn load_policy_ledger(&self) -> Result<PolicySampleLedger, CrabinaryError> {
        PolicySampleLedger::load_or_default(&self.policy_samples_path())
    }

    /// Atomically persists `ledger` into `policy_samples.bin`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] or [`CrabinaryError::WireLengthExceeded`] on failure.
    pub fn save_policy_ledger(&self, ledger: &PolicySampleLedger) -> Result<(), CrabinaryError> {
        ledger.save_atomic(&self.policy_samples_path())
    }

    /// Returns the content-addressed path `blobs/<2hex>/<62hex>` for `digest`.
    #[must_use]
    pub fn blob_path(&self, digest: SnapshotHash) -> PathBuf {
        let hex = digest.to_string();
        let (shard, tail) = hex.split_at(2);
        self.root.join("blobs").join(shard).join(tail)
    }

    /// Returns `generations/<k1_hex>` for level-1 key `k1`.
    #[must_use]
    pub fn generation_dir(&self, k1: SnapshotHash) -> PathBuf {
        self.root.join("generations").join(k1.to_string())
    }

    /// Returns `generations/<k1_hex>/<gen_hex>.manifest`.
    #[must_use]
    pub fn manifest_path(&self, k1: SnapshotHash, gen_key: SnapshotHash) -> PathBuf {
        self.generation_dir(k1).join(format!("{gen_key}.manifest"))
    }

    /// Returns `generations/<k1_hex>/<gen_hex>.lock`.
    #[must_use]
    pub fn lock_path(&self, k1: SnapshotHash, gen_key: SnapshotHash) -> PathBuf {
        self.generation_dir(k1).join(format!("{gen_key}.lock"))
    }

    fn transaction(&self, operation: FlockOperation) -> Result<StoreLock, CrabinaryError> {
        check_private_dir(&self.root)?;
        check_private_dir(&self.root.join("generations"))?;
        check_private_dir(&self.root.join("blobs"))?;
        let guard = lock(&self.root.join("transaction.lock"), operation)?;
        if matches!(operation, FlockOperation::LockExclusive) {
            self.discard_reclaim_trace()?;
        }
        Ok(guard)
    }

    /// Returns the path where bounded reclamation passes save their progress.
    #[must_use]
    pub fn reclaim_trace_path(&self) -> PathBuf {
        self.root.join("generation_reclaim.trace")
    }

    /// Removes saved reclamation progress, succeeding if it is already absent.
    ///
    /// # Errors
    /// Reports failures to remove the trace or sync its parent directory.
    pub fn discard_reclaim_trace(&self) -> Result<(), CrabinaryError> {
        let path = self.reclaim_trace_path();
        match fs::remove_file(&path) {
            Ok(()) => sync_parent(&path),
            Err(err) if err.kind() == io::ErrorKind::NotFound => Ok(()),
            Err(err) => Err(CrabinaryError::io_path(
                "discard generation trace",
                path,
                err,
            )),
        }
    }

    fn checked_blob_path(&self, digest: SnapshotHash) -> Result<PathBuf, CrabinaryError> {
        let path = self.blob_path(digest);
        if let Some(dir) = path.parent() {
            check_private_dir(dir)?;
        }
        Ok(path)
    }

    fn verify_artifact<'a>(
        &self,
        entry: impl Into<ArtifactView<'a>>,
    ) -> Result<File, CrabinaryError> {
        let entry = entry.into();
        verify_blob(
            &self.checked_blob_path(entry.blob_digest)?,
            entry.blob_digest,
            entry.byte_len,
        )
    }

    fn verify_artifacts(&self, m: &impl ManifestRecord) -> Result<(), CrabinaryError> {
        for entry in m.artifacts().filter(|a| !a.optional_omitted) {
            self.verify_artifact(entry)?;
        }
        Ok(())
    }

    /// Binds a fresh staging directory to the requested output set and predecessor leases.
    ///
    /// # Errors
    /// Rejects unsafe or empty requests and reports directory creation failures.
    pub fn begin_stage<'a>(
        &'a self,
        request: GenerationRequest<'a>,
    ) -> Result<StagedGeneration<'a>, CrabinaryError> {
        request.check(self)?;
        check_private_dir(&self.root)?;
        Ok(StagedGeneration {
            store: self,
            request,
            staging_dir: unique_dir(&self.root.join("staging"), request.k1)?,
            staged_blobs: Vec::new(),
        })
    }

    fn pin_candidate<'a>(
        &self,
        request: GenerationRequest<'_>,
        (gen_key, path): (SnapshotHash, &Path),
        scratch: &'a mut Vec<u8>,
    ) -> Result<Eligibility<(ManifestView<'a>, LeasePins)>, CrabinaryError> {
        let _guard = self.transaction(FlockOperation::LockShared)?;
        let k1 = request.k1;
        let lock_path = self.lock_path(k1, gen_key);
        if manifest_metadata(&lock_path)?.is_none() {
            return Ok(Eligibility::Unrelated);
        }
        let file = lock(&lock_path, FlockOperation::LockShared)?;
        let (manifest, pin) =
            match load_record::<ManifestView<'_>>(path, (k1, gen_key), Some(request), scratch)? {
                ReadOutcome::Stored(record) => record,
                ReadOutcome::Rejected(reason) => return Ok(Eligibility::Rejected(reason)),
                ReadOutcome::Incomplete | ReadOutcome::IntentionallyOmitted => {
                    return Ok(Eligibility::Unrelated);
                }
            };
        let mut disputes = Disputes::default();
        if !request.matches_outputs(&manifest)
            || disputes.disputed(self, k1, gen_key)?
            || !pin.matches_enrichment(path, k1, gen_key)?
        {
            return Ok(Eligibility::Unrelated);
        }
        if !request.parents_available(&mut disputes)? {
            return Ok(Eligibility::ParentsUnavailable);
        }
        if let Err(error) = self.verify_artifacts(&manifest) {
            return Ok(Eligibility::Rejected(artifact_failure(error)?));
        }
        let reader_path = reader_path(path, pin.digest);
        if manifest_metadata(&reader_path)?.is_none() {
            self.discard_reclaim_trace()?;
        }
        let reader = lock(&reader_path, FlockOperation::LockShared)?;
        let pins = LeasePins {
            lock: file,
            _reader: reader,
            pin,
            k1,
            gen_key,
        };
        Ok(Eligibility::Pinned((manifest, pins)))
    }

    /// Checks eligibility and all stored outputs before resolving each candidate's reads in order.
    /// Validation stops at the first divergence and rechecks the publication and parents before grant.
    /// A hit grants reuse; an intact divergent candidate is pinned only for proof comparison.
    ///
    /// # Errors
    /// Returns invalid request, directory, locking, or quarantine errors.
    pub fn lookup_k1<R: DepReadResolver + ?Sized>(
        &self,
        request: GenerationRequest<'_>,
        resolver: &mut R,
    ) -> Result<LookupResult, CrabinaryError> {
        request.check(self)?;
        let k1 = request.k1;
        let dir = self.generation_dir(k1);
        let mut result = LookupResult {
            decision: ReuseDecision::RecomputedCacheMiss,
            outcome: ReadOutcome::Incomplete,
            comparison: None,
            first_changed_input: None,
            isolated_path: None,
        };
        let mut retained = None;
        let mut rejected = Vec::new();
        let candidates = {
            let _guard = self.transaction(FlockOperation::LockShared)?;
            list_sorted_manifests(&dir)?
        };
        let mut scratch = Vec::new();
        let count = candidates.len();
        for (index, (gen_key, path)) in candidates.into_iter().enumerate() {
            let (manifest, pins) =
                match self.pin_candidate(request, (gen_key, &path), &mut scratch)? {
                    Eligibility::Pinned(candidate) => candidate,
                    Eligibility::Unrelated => continue,
                    Eligibility::ParentsUnavailable => break,
                    Eligibility::Rejected(reason) => {
                        rejected.push((gen_key, reason));
                        continue;
                    }
                };
            let validation = validate_ordered_view(manifest.read_log, resolver);
            let matched = matches!(validation, OrderedValidationOutcome::AllMatched { .. });
            if !matched && retained.is_some() {
                continue;
            }
            let deciding = matched || index + 1 == count;
            if deciding {
                self.quarantine(k1, &rejected, &mut result)?;
                rejected.clear();
            }
            let Some(pins) = self.admit(request, (pins, &manifest), &mut result)? else {
                continue;
            };
            let evidence = ComparisonLease {
                pins,
                store: self.clone(),
                manifest: manifest.into(),
            };
            if let OrderedValidationOutcome::StoppedAtMismatch {
                entry, observed, ..
            } = validation
            {
                let changed = observed.map(|_| entry.key.to_owned());
                if deciding {
                    return Ok(result.with_comparison(evidence, changed));
                }
                retained = Some((evidence, changed));
                continue;
            }
            return Ok(LookupResult {
                decision: ReuseDecision::CacheHit,
                outcome: ReadOutcome::Stored(GenerationLease { evidence }),
                comparison: None,
                first_changed_input: None,
                isolated_path: None,
            });
        }
        self.quarantine(k1, &rejected, &mut result)?;
        if let Some((mut evidence, changed)) = retained
            && let Some(pins) =
                self.admit(request, (evidence.pins, &evidence.manifest), &mut result)?
        {
            evidence.pins = pins;
            return Ok(result.with_comparison(evidence, changed));
        }
        Ok(result)
    }

    fn admit(
        &self,
        request: GenerationRequest<'_>,
        (pins, manifest): (LeasePins, &impl ManifestRecord),
        result: &mut LookupResult,
    ) -> Result<Option<LeasePins>, CrabinaryError> {
        let guard = self.transaction(FlockOperation::LockShared)?;
        let mut disputes = Disputes::default();
        if !request.parents_available(&mut disputes)? {
            return Ok(None);
        }
        match pins.verify(self, manifest, &mut disputes) {
            Ok(()) => Ok(Some(pins)),
            Err(CrabinaryError::InvalidInput { .. }) => Ok(None),
            Err(error) => {
                let reason = artifact_failure(error)?;
                let key = pins.gen_key;
                drop(pins);
                drop(guard);
                self.quarantine(request.k1, &[(key, reason)], result)?;
                Ok(None)
            }
        }
    }

    fn quarantine(
        &self,
        k1: SnapshotHash,
        rejected: &[(SnapshotHash, RejectionReason)],
        result: &mut LookupResult,
    ) -> Result<(), CrabinaryError> {
        if rejected.is_empty() {
            return Ok(());
        }
        let _transaction = self.transaction(FlockOperation::LockExclusive)?;
        let mut disputes = Disputes::default();
        let mut scratch = Vec::new();
        for &(key, reason) in rejected {
            result.outcome = ReadOutcome::Rejected(reason);
            let path = self.manifest_path(k1, key);
            if manifest_metadata(&path)?.is_none() || disputes.disputed(self, k1, key)? {
                continue;
            }
            let file = open_lock_file(&self.lock_path(k1, key))?;
            match rustix::fs::flock(&file, FlockOperation::NonBlockingLockExclusive) {
                Ok(()) => {}
                Err(Errno::WOULDBLOCK) => continue,
                Err(err) => {
                    return Err(CrabinaryError::io_path(
                        "lock rejected generation",
                        path,
                        err.into(),
                    ));
                }
            }
            match load_record::<ManifestView<'_>>(&path, (k1, key), None, &mut scratch)? {
                ReadOutcome::Stored((m, _)) => match self.verify_artifacts(&m) {
                    Ok(()) => continue,
                    Err(err) => {
                        artifact_failure(err)?;
                    }
                },
                ReadOutcome::Rejected(_) => {}
                ReadOutcome::Incomplete | ReadOutcome::IntentionallyOmitted => continue,
            }
            let isolated = self.isolate_rejected(k1, key, &path)?;
            result.decision = ReuseDecision::RecomputedCorruptIsolated;
            result.isolated_path = Some(isolated);
        }
        Ok(())
    }

    /// Installs an executable at its requested path, never as a shared immutable blob.
    ///
    /// # Errors
    /// Returns the failed output operation without first removing a prior executable.
    pub fn materialize_executable(src: &Path, dst: &Path) -> Result<(), CrabinaryError> {
        if src == dst {
            let runnable = files::runnable(src)
                .map_err(|err| CrabinaryError::io_path("check executable", src, err))?;
            if !runnable {
                return Err(invalid("requested executable is not runnable"));
            }
            return Ok(());
        }
        materialize(src, dst, None)?;
        Ok(())
    }
}

fn artifact_failure(err: CrabinaryError) -> Result<RejectionReason, CrabinaryError> {
    match &err {
        CrabinaryError::CacheCorrupt { .. } => Ok(RejectionReason::CorruptDigest),
        CrabinaryError::Io { source, .. } if source.kind() == io::ErrorKind::NotFound => {
            Ok(RejectionReason::MissingMandatoryFile)
        }
        _ => Err(err),
    }
}

fn entries(
    dir: &Path,
) -> Result<impl Iterator<Item = Result<fs::DirEntry, CrabinaryError>>, CrabinaryError> {
    let rd = fs::read_dir(dir)
        .map_err(|err| CrabinaryError::io_path("read store directory", dir, err))?;
    Ok(rd.map(move |entry| {
        entry.map_err(|err| CrabinaryError::io_path("read store entry", dir, err))
    }))
}

fn load_manifest(
    path: &Path,
    k1: SnapshotHash,
    key: SnapshotHash,
    expected: Option<GenerationRequest<'_>>,
) -> Result<ReadOutcome<(GenerationManifest, ManifestPin)>, CrabinaryError> {
    load_record(path, (k1, key), expected, &mut Vec::new())
}

fn load_record<'a, M: From<ManifestView<'a>>>(
    path: &Path,
    (k1, key): (SnapshotHash, SnapshotHash),
    expected: Option<GenerationRequest<'_>>,
    bytes: &'a mut Vec<u8>,
) -> Result<ReadOutcome<(M, ManifestPin)>, CrabinaryError> {
    let mut file = match open_immutable(path, key) {
        Ok(file) => file,
        Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(ReadOutcome::Incomplete);
        }
        Err(CrabinaryError::CacheCorrupt { .. }) => {
            return Ok(ReadOutcome::Rejected(RejectionReason::CorruptDigest));
        }
        Err(err) => return Err(err),
    };
    bytes.clear();
    file.read_to_end(bytes)
        .map_err(|err| CrabinaryError::io_path("read generation", path, err))?;
    let header = match ManifestHeader::parse(bytes) {
        Ok(header) => header,
        Err((reason, _)) => return Ok(ReadOutcome::Rejected(reason)),
    };
    if header.k1 != k1 {
        return Ok(ReadOutcome::Rejected(RejectionReason::FormatMismatch));
    }
    if expected.is_some_and(|r| {
        r.unit_id != header.unit_id
            || r.config_id != header.config_id
            || r.tool_version != header.tool_version
            || r.codegen_path != header.codegen_path
    }) {
        return Ok(ReadOutcome::Incomplete);
    }
    let m = match header.decode() {
        Ok(m) => m,
        Err((reason, _)) => return Ok(ReadOutcome::Rejected(reason)),
    };
    if m.generation_key() != key {
        return Ok(ReadOutcome::Rejected(RejectionReason::FormatMismatch));
    }
    if let Err(reason) =
        validate_contents(m.completion_ok, m.tool_version, m.read_log, m.artifacts())
    {
        return Ok(ReadOutcome::Rejected(reason));
    }
    Ok(ReadOutcome::Stored((
        m.into(),
        ManifestPin::new(file, bytes),
    )))
}

fn list_sorted_manifests(dir: &Path) -> Result<Vec<(SnapshotHash, PathBuf)>, CrabinaryError> {
    match check_private_dir(dir) {
        Err(CrabinaryError::Io { source, .. }) if source.kind() == io::ErrorKind::NotFound => {
            return Ok(Vec::new());
        }
        Err(err) => return Err(err),
        Ok(()) => {}
    }
    let mut out = Vec::new();
    for entry in entries(dir)? {
        let path = entry?.path();
        if path.extension().and_then(|e| e.to_str()) != Some("manifest") {
            continue;
        }
        let Some(stem) = path.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        if let Ok(gen_key) = SnapshotHash::from_hex(stem)
            && gen_key.to_string() == stem
        {
            out.push((gen_key, path));
        }
    }
    out.sort_by_key(|a| a.0);
    Ok(out)
}
