//! Cache read outcomes, #33/#173/#174 storage policies, and persistent cost sample ledger (`SPEC.md` 6.2, 6.3).

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::Write;
use std::path::Path;

use crate::adapter::SnapshotHash;
use crate::error::CrabinaryError;
use crate::wire::{WIRE_MAGIC, WIRE_VERSION, WireReader, WireWriter};

const POLICY_LEDGER_MAGIC: [u8; 4] = *b"CBPS";
const POLICY_LEDGER_FORMAT_VERSION: u32 = 2;
const LEDGER_CHECKSUM_LEN: usize = 32;
const LEDGER_MIN_BYTES: usize = 4 + 2 + 4 + 4 + LEDGER_CHECKSUM_LEN;

/// Minimum collected samples per `(query_kind, size_bucket)` before policy `#173` overrides `#33`.
pub const DEFAULT_MIN_POLICY_SAMPLES: u32 = 8;

/// Reason a cached artifact or generation was rejected during validation (`SPEC.md` 6.3).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum RejectionReason {
    /// A mandatory artifact file or companion was missing from the store.
    MissingMandatoryFile = 0,
    /// Manifest or blob bytes failed `blake3` integrity or `0444` permission verification.
    CorruptDigest = 1,
    /// Manifest magic, wire version, or format version did not match this toolchain.
    FormatMismatch = 2,
    /// Concurrent writers produced differing deterministic outputs for the same key.
    ConcurrentConflict = 3,
    /// An input dependency could not be verified on disk or in the environment.
    UnverifiableInput = 4,
}

impl RejectionReason {
    /// Returns the stable binary tag for this rejection reason.
    #[must_use]
    pub const fn as_tag(self) -> u8 {
        self as u8
    }

    /// Decodes a binary tag into a [`RejectionReason`].
    #[must_use]
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::MissingMandatoryFile),
            1 => Some(Self::CorruptDigest),
            2 => Some(Self::FormatMismatch),
            3 => Some(Self::ConcurrentConflict),
            4 => Some(Self::UnverifiableInput),
            _ => None,
        }
    }
}

/// Outcome of reading an entry or generation from the store (`SPEC.md` 6.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ReadOutcome<T> {
    /// Value was present and passed all integrity and dependency checks.
    Stored(T),
    /// Cache kept validation metadata only and intentionally omitted the optional value.
    IntentionallyOmitted,
    /// Generation write is still incomplete or a predecessor lacks final success status.
    Incomplete,
    /// Stored entry was unusable or corrupt; caller must recompute from inputs.
    Rejected(RejectionReason),
}

impl<T> ReadOutcome<T> {
    /// Returns `true` when the outcome holds a verified [`ReadOutcome::Stored`] value.
    #[must_use]
    pub const fn is_stored(&self) -> bool {
        matches!(self, Self::Stored(_))
    }

    /// Consumes the outcome and returns `Some(value)` only for [`ReadOutcome::Stored`].
    #[must_use]
    pub fn into_stored(self) -> Option<T> {
        match self {
            Self::Stored(value) => Some(value),
            Self::IntentionallyOmitted | Self::Incomplete | Self::Rejected(_) => None,
        }
    }
}

/// Storage admission policy governing optional cached values (`SPEC.md` 1.3, 6.2).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum CachePolicyKind {
    /// Policy `#33`: fixed per-query-type admission rule.
    Fixed33 = 0,
    /// Policy `#173`: store iff `H * (C - V) - M > 0`, prioritized by net CPU saved per byte.
    CpuPerByte173 = 1,
    /// Policy `#174`: admit optional values only on or after the second request.
    SecondRequest174 = 2,
}

impl CachePolicyKind {
    /// Returns the stable binary tag for this policy kind.
    #[must_use]
    pub const fn as_tag(self) -> u8 {
        self as u8
    }

    /// Decodes a binary tag into a [`CachePolicyKind`].
    #[must_use]
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::Fixed33),
            1 => Some(Self::CpuPerByte173),
            2 => Some(Self::SecondRequest174),
            _ => None,
        }
    }
}

/// Single observed CPU and storage cost sample for policy `#173` (`SPEC.md` 6.2).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct CostSample {
    /// Logical query category name.
    pub query_kind: &'static str,
    /// Logarithmic or discrete size bucket index.
    pub size_bucket: u8,
    /// Expected number of valid future uses (`H`).
    pub expected_uses_h: f64,
    /// CPU time in nanoseconds to recompute the value (`C`).
    pub recompute_cpu_ns: u64,
    /// CPU time in nanoseconds to validate and read the stored value once (`V`).
    pub validate_read_cpu_ns: u64,
    /// Total maintenance CPU time in nanoseconds for encoding, writing, promoting, and GC (`M`).
    pub maintenance_cpu_ns: u64,
    /// Additional physical bytes occupied by the value and its index records (`D`).
    pub extra_physical_bytes_d: u64,
}

impl CostSample {
    fn savings(&self) -> (f64, f64) {
        savings_and_priority(
            self.expected_uses_h,
            (self.recompute_cpu_ns, self.validate_read_cpu_ns),
            self.maintenance_cpu_ns,
            self.extra_physical_bytes_d.max(1),
        )
    }

    /// Computes `H * (C - V) - M`, saturating at finite limits. Invalid use counts yield no savings.
    #[must_use]
    pub fn net_cpu_saved_ns(&self) -> f64 {
        self.savings().0
    }

    /// Returns `true` iff policy `#173` admits this sample (`net_cpu_saved_ns > 0`).
    #[must_use]
    pub fn should_store(&self) -> bool {
        self.net_cpu_saved_ns() > 0.0
    }

    /// Computes `(H * (C - V) - M) / D.max(1)`, saturating only the final positive priority.
    #[must_use]
    pub fn priority_ns_per_byte(&self) -> f64 {
        self.savings().1
    }
}

fn savings_and_priority(
    uses: f64,
    (recompute, validate): (u64, u64),
    maintenance: u64,
    bytes: u64,
) -> (f64, f64) {
    if !uses.is_finite() || uses < 0.0 {
        return (0.0, 0.0);
    }
    let delta = u64_to_f64(recompute.abs_diff(validate));
    let delta = if recompute < validate { -delta } else { delta };
    let maintenance = u64_to_f64(maintenance);
    let net = uses.mul_add(delta, -maintenance);
    if net <= 0.0 {
        return (net.max(f64::MIN), 0.0);
    }
    let bytes = u64_to_f64(bytes);
    if net.is_finite() {
        return (net, net / bytes);
    }
    let priority = uses.mul_add(delta / bytes, -maintenance / bytes);
    (f64::MAX, priority.min(f64::MAX))
}

/// Admission and priority decision produced by a frozen build policy.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct PolicyDecision {
    /// Whether the optional value should be stored in the cache.
    pub should_store: bool,
    /// Admission priority in nanoseconds saved per extra byte (0.0 when omitted).
    pub priority: f64,
    /// Effective policy applied (shows `Fixed33` when `#173` falls back below sample threshold).
    pub effective_policy: CachePolicyKind,
}

/// Aggregated statistics for one `(query_kind, size_bucket)` pair persisted in `policy_samples.bin`.
#[derive(Clone, Debug, PartialEq)]
pub struct BucketStats {
    /// Number of recorded samples in this bucket.
    pub sample_count: u32,
    /// Running mean of finite nonnegative use counts, even when their sum would overflow.
    pub mean_expected_uses_h: f64,
    /// Saturating sum of `recompute_cpu_ns` values.
    pub sum_recompute_cpu_ns: u64,
    /// Saturating sum of `validate_read_cpu_ns` values.
    pub sum_validate_read_cpu_ns: u64,
    /// Saturating sum of `maintenance_cpu_ns` values.
    pub sum_maintenance_cpu_ns: u64,
    /// Saturating sum of `extra_physical_bytes_d` values.
    pub sum_extra_physical_bytes_d: u64,
}

impl BucketStats {
    const fn empty() -> Self {
        Self {
            sample_count: 0,
            mean_expected_uses_h: 0.0,
            sum_recompute_cpu_ns: 0,
            sum_validate_read_cpu_ns: 0,
            sum_maintenance_cpu_ns: 0,
            sum_extra_physical_bytes_d: 0,
        }
    }

    fn record(&mut self, sample: &CostSample) {
        let Some(count) = self.sample_count.checked_add(1) else {
            return;
        };
        self.sample_count = count;
        self.mean_expected_uses_h +=
            (sample.expected_uses_h - self.mean_expected_uses_h) / f64::from(count);
        self.sum_recompute_cpu_ns = self
            .sum_recompute_cpu_ns
            .saturating_add(sample.recompute_cpu_ns);
        self.sum_validate_read_cpu_ns = self
            .sum_validate_read_cpu_ns
            .saturating_add(sample.validate_read_cpu_ns);
        self.sum_maintenance_cpu_ns = self
            .sum_maintenance_cpu_ns
            .saturating_add(sample.maintenance_cpu_ns);
        self.sum_extra_physical_bytes_d = self
            .sum_extra_physical_bytes_d
            .saturating_add(sample.extra_physical_bytes_d);
    }

    /// Evaluates `#173` on bucket means. The sample count cancels from the net/byte ratio.
    #[must_use]
    pub fn evaluate_173(&self) -> (bool, f64) {
        if self.sample_count == 0 {
            return (false, 0.0);
        }
        let (net, priority) = savings_and_priority(
            self.mean_expected_uses_h,
            (self.sum_recompute_cpu_ns, self.sum_validate_read_cpu_ns),
            self.sum_maintenance_cpu_ns,
            self.sum_extra_physical_bytes_d
                .max(u64::from(self.sample_count)),
        );
        (net > 0.0, priority)
    }
}

/// Fixed `#33` reference admission rule by query kind.
#[must_use]
pub fn fixed33_default_for_query(query_kind: &str) -> bool {
    !matches!(query_kind, "optional_symbol_names" | "optional_mir_dump")
}

/// Immutable per-build policy snapshot ensuring storage rules remain constant within one build (`SPEC.md` 6.2).
#[derive(Clone, Debug, PartialEq)]
pub struct BuildPolicySnapshot {
    kind: CachePolicyKind,
    min_samples: u32,
    buckets: BTreeMap<(String, u8), BucketStats>,
}

impl BuildPolicySnapshot {
    /// Returns the configured top-level policy kind.
    #[must_use]
    pub const fn kind(&self) -> CachePolicyKind {
        self.kind
    }

    /// Evaluates whether an optional value should be stored under the frozen build policy.
    ///
    /// Storage scores and decisions never alter dependency validation truth.
    #[must_use]
    pub fn decide(&self, query_kind: &str, size_bucket: u8, seen_count: u32) -> PolicyDecision {
        if self.kind == CachePolicyKind::CpuPerByte173
            && let Some(stats) = self.buckets.get(&(query_kind.to_owned(), size_bucket))
            && stats.sample_count >= self.min_samples
        {
            let (should_store, priority) = stats.evaluate_173();
            return PolicyDecision {
                should_store,
                priority,
                effective_policy: self.kind,
            };
        }
        let (effective_policy, should_store) = match self.kind {
            CachePolicyKind::SecondRequest174 => (self.kind, seen_count >= 1),
            CachePolicyKind::Fixed33 | CachePolicyKind::CpuPerByte173 => (
                CachePolicyKind::Fixed33,
                fixed33_default_for_query(query_kind),
            ),
        };
        PolicyDecision {
            should_store,
            priority: if should_store { 1.0 } else { 0.0 },
            effective_policy,
        }
    }
}

/// Persistent ledger of `#173` cost samples and `#174` request counts backed by `policy_samples.bin`.
#[derive(Clone, Debug, PartialEq)]
pub struct PolicySampleLedger {
    min_samples: u32,
    buckets: BTreeMap<(String, u8), BucketStats>,
    seen_requests: BTreeMap<SnapshotHash, u32>,
}

impl Default for PolicySampleLedger {
    fn default() -> Self {
        Self::new(DEFAULT_MIN_POLICY_SAMPLES)
    }
}

impl PolicySampleLedger {
    /// Creates an empty ledger requiring `min_samples` per bucket before `#173` overrides `#33`.
    #[must_use]
    pub fn new(min_samples: u32) -> Self {
        Self {
            min_samples: min_samples.max(1),
            buckets: BTreeMap::new(),
            seen_requests: BTreeMap::new(),
        }
    }

    /// Returns the minimum sample threshold per bucket.
    #[must_use]
    pub const fn min_samples(&self) -> u32 {
        self.min_samples
    }

    /// Records a finite nonnegative use estimate unless the bucket's count is already full.
    pub fn record_sample(&mut self, sample: &CostSample) {
        if !sample.expected_uses_h.is_finite() || sample.expected_uses_h < 0.0 {
            return;
        }
        let key = (sample.query_kind.to_owned(), sample.size_bucket);
        self.buckets
            .entry(key)
            .or_insert_with(BucketStats::empty)
            .record(sample);
    }

    /// Returns the number of prior requests observed for `key` under policy `#174`.
    #[must_use]
    pub fn seen_count(&self, key: SnapshotHash) -> u32 {
        self.seen_requests.get(&key).copied().unwrap_or(0)
    }

    /// Records one request for `key` and returns the prior request count before incrementing.
    pub fn observe_request(&mut self, key: SnapshotHash) -> u32 {
        let entry = self.seen_requests.entry(key).or_insert(0);
        let prior = *entry;
        *entry = entry.saturating_add(1);
        prior
    }

    /// Returns aggregated statistics for `(query_kind, size_bucket)` if present.
    #[must_use]
    pub fn bucket(&self, query_kind: &str, size_bucket: u8) -> Option<&BucketStats> {
        self.buckets.get(&(query_kind.to_owned(), size_bucket))
    }

    /// Captures a frozen [`BuildPolicySnapshot`] that stays constant for an entire build.
    #[must_use]
    pub fn snapshot_for_build(&self, kind: CachePolicyKind) -> BuildPolicySnapshot {
        BuildPolicySnapshot {
            kind,
            min_samples: self.min_samples,
            buckets: self.buckets.clone(),
        }
    }

    /// Encodes the ledger with magic, version, and trailing 32-byte `blake3` checksum into `out`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if counts or query names exceed `u32::MAX`.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), CrabinaryError> {
        let start = out.len();
        let mut writer = WireWriter::new(out);
        writer.write_raw(&WIRE_MAGIC);
        writer.write_raw(&POLICY_LEDGER_MAGIC);
        writer.write_u16(WIRE_VERSION);
        writer.write_u32(POLICY_LEDGER_FORMAT_VERSION);
        writer.write_u32(self.min_samples);
        writer.write_count(self.buckets.len())?;
        for ((query_kind, size_bucket), stats) in &self.buckets {
            writer.write_str(query_kind)?;
            writer.write_u8(*size_bucket);
            writer.write_u32(stats.sample_count);
            writer.write_u64(stats.mean_expected_uses_h.to_bits());
            writer.write_u64(stats.sum_recompute_cpu_ns);
            writer.write_u64(stats.sum_validate_read_cpu_ns);
            writer.write_u64(stats.sum_maintenance_cpu_ns);
            writer.write_u64(stats.sum_extra_physical_bytes_d);
        }
        writer.write_count(self.seen_requests.len())?;
        for (key, count) in &self.seen_requests {
            key.encode(&mut writer);
            writer.write_u32(*count);
        }
        let digest = SnapshotHash::hash_bytes(&out[start..]);
        WireWriter::new(out).write_raw(digest.as_bytes());
        Ok(())
    }

    /// Decodes and checksum-verifies a `policy_samples.bin` payload.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::CacheCorrupt`] on magic, version, or checksum mismatch, or wire errors on truncation.
    pub fn decode(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        if bytes.len() < LEDGER_MIN_BYTES {
            return Err(CrabinaryError::CacheCorrupt {
                digest: SnapshotHash::hash_bytes(bytes).to_string(),
                detail: "policy_samples.bin truncated below minimum header+checksum size"
                    .to_owned(),
            });
        }
        let (payload, checksum) = bytes.split_at(bytes.len() - LEDGER_CHECKSUM_LEN);
        let actual_digest = SnapshotHash::hash_bytes(payload);
        if actual_digest.as_bytes() != checksum {
            return Err(CrabinaryError::CacheCorrupt {
                digest: actual_digest.to_string(),
                detail: "policy_samples.bin checksum mismatch".to_owned(),
            });
        }
        let mut reader = WireReader::new(payload);
        let wire_magic = reader.read_array::<4>()?;
        let ledger_magic = reader.read_array::<4>()?;
        let wire_version = reader.read_u16()?;
        let format_version = reader.read_u32()?;
        if wire_magic != WIRE_MAGIC
            || ledger_magic != POLICY_LEDGER_MAGIC
            || wire_version != WIRE_VERSION
            || format_version != POLICY_LEDGER_FORMAT_VERSION
        {
            return Err(CrabinaryError::CacheCorrupt {
                digest: actual_digest.to_string(),
                detail: "policy_samples.bin header or format version mismatch".to_owned(),
            });
        }
        let min_samples = reader.read_u32()?.max(1);
        let bucket_count = reader.read_count()?;
        let mut buckets = BTreeMap::new();
        for _ in 0..bucket_count {
            let query_kind = reader.read_str()?.to_owned();
            let size_bucket = reader.read_u8()?;
            let sample_count = reader.read_u32()?;
            let mean_expected_uses_h = f64::from_bits(reader.read_u64()?);
            if sample_count == 0 || !mean_expected_uses_h.is_finite() || mean_expected_uses_h < 0.0
            {
                return Err(CrabinaryError::CacheCorrupt {
                    digest: actual_digest.to_string(),
                    detail: "policy_samples.bin contained an invalid sample count or mean"
                        .to_owned(),
                });
            }
            let stats = BucketStats {
                sample_count,
                mean_expected_uses_h,
                sum_recompute_cpu_ns: reader.read_u64()?,
                sum_validate_read_cpu_ns: reader.read_u64()?,
                sum_maintenance_cpu_ns: reader.read_u64()?,
                sum_extra_physical_bytes_d: reader.read_u64()?,
            };
            buckets.insert((query_kind, size_bucket), stats);
        }
        let seen_count = reader.read_count()?;
        let mut seen_requests = BTreeMap::new();
        for _ in 0..seen_count {
            let key = SnapshotHash::decode(&mut reader)?;
            let count = reader.read_u32()?;
            seen_requests.insert(key, count);
        }
        reader.finish()?;
        Ok(Self {
            min_samples,
            buckets,
            seen_requests,
        })
    }

    /// Loads `policy_samples.bin` from `path`, returning an empty default ledger if absent.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] on read failure or [`CrabinaryError::CacheCorrupt`] on damaged bytes.
    pub fn load_or_default(path: &Path) -> Result<Self, CrabinaryError> {
        match fs::read(path) {
            Ok(bytes) => Self::decode(&bytes),
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(err) => Err(CrabinaryError::io_path(
                "read policy_samples.bin",
                path,
                err,
            )),
        }
    }

    /// Atomically writes `policy_samples.bin` to `path` via a synced temporary file and rename.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Io`] or [`CrabinaryError::WireLengthExceeded`] on failure.
    pub fn save_atomic(&self, path: &Path) -> Result<(), CrabinaryError> {
        let mut encoded = Vec::new();
        self.encode(&mut encoded)?;
        let tmp_path = super::store::temp_sibling_path(path);
        let mut file = File::create_new(&tmp_path)
            .map_err(|err| CrabinaryError::io_path("create policy ledger", &tmp_path, err))?;
        let _cleanup = std::mem::DropGuard::new(&tmp_path, |tmp| {
            let _ = fs::remove_file(tmp);
        });
        file.write_all(&encoded)
            .and_then(|()| file.sync_all())
            .map_err(|err| CrabinaryError::io_path("write policy ledger", &tmp_path, err))?;
        super::store::replace(&tmp_path, path)
    }
}

fn u64_to_f64(value: u64) -> f64 {
    let hi = u32::try_from(value >> 32).unwrap_or(u32::MAX);
    let lo = u32::try_from(value & u64::from(u32::MAX)).unwrap_or(0);
    f64::from(hi) * 4_294_967_296.0 + f64::from(lo)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn finite_samples_remain_decodable_when_their_sum_overflows() {
        let mut ledger = PolicySampleLedger::new(2);
        let key = SnapshotHash::hash_bytes(b"names");
        ledger.observe_request(key);
        let sample = CostSample {
            query_kind: "optional_symbol_names",
            size_bucket: 1,
            expected_uses_h: f64::MAX,
            recompute_cpu_ns: 2,
            validate_read_cpu_ns: 1,
            maintenance_cpu_ns: 0,
            extra_physical_bytes_d: 2,
        };
        ledger.record_sample(&sample);
        ledger.record_sample(&sample);
        let mut encoded = Vec::new();
        ledger.encode(&mut encoded).unwrap();
        let restored = PolicySampleLedger::decode(&encoded).unwrap();
        assert_eq!(restored, ledger);
        assert_eq!(restored.seen_count(key), 1);
        let bucket = restored.bucket(sample.query_kind, 1).unwrap();
        assert_eq!(bucket.sample_count, 2);
        let policy = restored.snapshot_for_build(CachePolicyKind::CpuPerByte173);
        let decision = policy.decide(sample.query_kind, 1, 0);
        assert!(decision.should_store);
        assert_eq!(decision.effective_policy, CachePolicyKind::CpuPerByte173);
        assert_eq!(decision.priority.to_bits(), (f64::MAX / 2.0).to_bits());
    }

    #[test]
    fn finite_priorities_do_not_overflow_before_dividing_by_bytes() {
        for (cost, bytes, priority) in [(2, 4, f64::MAX / 2.0), (2, 1, f64::MAX), (0, 1, 0.0)] {
            let sample = CostSample {
                query_kind: "optional_symbol_names",
                size_bucket: 2,
                expected_uses_h: f64::MAX,
                recompute_cpu_ns: cost,
                validate_read_cpu_ns: 0,
                maintenance_cpu_ns: 0,
                extra_physical_bytes_d: bytes,
            };
            assert_eq!(sample.priority_ns_per_byte().to_bits(), priority.to_bits());
            assert!(sample.net_cpu_saved_ns().is_finite());
            let mut ledger = PolicySampleLedger::new(1);
            ledger.record_sample(&sample);
            let policy = ledger.snapshot_for_build(CachePolicyKind::CpuPerByte173);
            let decision = policy.decide(sample.query_kind, 2, 0);
            assert_eq!(decision.priority.to_bits(), priority.to_bits());
            assert_eq!(decision.should_store, priority > 0.0);
        }
    }

    /// Property: `#173` admits strictly when `H * (C - V) - M > 0` and prioritizes by net ns/byte.
    /// Seam: [`CostSample`] and [`BuildPolicySnapshot::decide`].
    /// Oracle: exact `SPEC.md` 6.2 arithmetic example (`2 * (4 - 0.5) - 1 = 6 ms` over `2 MiB` = `3 ms/MiB`).
    /// Fault: off-by-one `>= 0`, `u64` subtraction underflow when `V > C`, or ignoring `D.max(1)`.
    /// Probe: changing `>` to `>=` admits the zero-savings sample; flipping `C - V` underflows.
    #[test]
    fn policy_173_math_zero_boundary_and_threshold_fallback() {
        let spec_example = CostSample {
            query_kind: "type_of",
            size_bucket: 3,
            expected_uses_h: 2.0,
            recompute_cpu_ns: 4_000_000,
            validate_read_cpu_ns: 500_000,
            maintenance_cpu_ns: 1_000_000,
            extra_physical_bytes_d: 2 * 1024 * 1024,
        };
        assert!((spec_example.net_cpu_saved_ns() - 6_000_000.0).abs() < 1e-6);
        assert!(spec_example.should_store());
        assert!((spec_example.priority_ns_per_byte() - (6_000_000.0 / 2_097_152.0)).abs() < 1e-9);

        let zero_net = CostSample {
            query_kind: "optional_symbol_names",
            size_bucket: 1,
            expected_uses_h: 2.0,
            recompute_cpu_ns: 1_500_000,
            validate_read_cpu_ns: 1_000_000,
            maintenance_cpu_ns: 1_000_000,
            extra_physical_bytes_d: 0,
        };
        assert!((zero_net.net_cpu_saved_ns() - 0.0).abs() < 1e-6);
        assert!(!zero_net.should_store());
        assert!((zero_net.priority_ns_per_byte() - 0.0).abs() < 1e-6);

        let expensive_validate = CostSample {
            query_kind: "optional_symbol_names",
            size_bucket: 1,
            expected_uses_h: 3.0,
            recompute_cpu_ns: 100,
            validate_read_cpu_ns: 500,
            maintenance_cpu_ns: 50,
            extra_physical_bytes_d: 0,
        };
        assert!(expensive_validate.net_cpu_saved_ns() < 0.0);
        assert!(!expensive_validate.should_store());

        let mut ledger = PolicySampleLedger::new(3);
        ledger.record_sample(&spec_example);
        ledger.record_sample(&spec_example);
        let below_threshold = ledger.snapshot_for_build(CachePolicyKind::CpuPerByte173);
        let d_fallback = below_threshold.decide("optional_symbol_names", 3, 0);
        assert_eq!(d_fallback.effective_policy, CachePolicyKind::Fixed33);
        assert!(!d_fallback.should_store);

        let d_fixed_hit = below_threshold.decide("type_of", 3, 0);
        assert_eq!(d_fixed_hit.effective_policy, CachePolicyKind::Fixed33);
        assert!(d_fixed_hit.should_store);

        ledger.record_sample(&spec_example);
        let above_threshold = ledger.snapshot_for_build(CachePolicyKind::CpuPerByte173);
        let d_173 = above_threshold.decide("type_of", 3, 0);
        assert_eq!(d_173.effective_policy, CachePolicyKind::CpuPerByte173);
        assert!(d_173.should_store);
        assert!(d_173.priority > 1.0);

        ledger.record_sample(&CostSample {
            validate_read_cpu_ns: 100_000_000,
            ..spec_example
        });
        assert!(above_threshold.decide("type_of", 3, 0).should_store);
        assert!(
            !ledger
                .snapshot_for_build(CachePolicyKind::CpuPerByte173)
                .decide("type_of", 3, 0)
                .should_store
        );
    }

    /// Property: `#174` omits on first request (`seen == 0`) and admits on second (`seen >= 1`), and ledger persists with checksum.
    /// Seam: [`PolicySampleLedger`] binary codec and [`BuildPolicySnapshot::decide`].
    /// Oracle: `SPEC.md` 1.3 `#174` and bit-flip corruption detection in `policy_samples.bin`.
    /// Fault: admitting on first request or silently accepting corrupted `policy_samples.bin`.
    /// Probe: changing `seen_count >= 1` to `>= 0` fails the first-request check; flipping a byte fails decode.
    #[test]
    fn policy_174_second_request_and_binary_ledger_round_trip() {
        let mut ledger = PolicySampleLedger::new(2);
        let key = SnapshotHash::hash_bytes(b"query-item-a");
        let snap174 = ledger.snapshot_for_build(CachePolicyKind::SecondRequest174);

        let first_seen = ledger.observe_request(key);
        assert_eq!(first_seen, 0);
        assert!(!snap174.decide("type_of", 0, first_seen).should_store);

        let second_seen = ledger.observe_request(key);
        assert_eq!(second_seen, 1);
        assert!(snap174.decide("type_of", 0, second_seen).should_store);

        ledger.record_sample(&CostSample {
            query_kind: "type_of",
            size_bucket: 2,
            expected_uses_h: 4.0,
            recompute_cpu_ns: 2_000,
            validate_read_cpu_ns: 200,
            maintenance_cpu_ns: 500,
            extra_physical_bytes_d: 64,
        });

        let mut encoded = Vec::new();
        ledger.encode(&mut encoded).unwrap();
        let decoded = PolicySampleLedger::decode(&encoded).unwrap();
        assert_eq!(decoded, ledger);

        encoded[12] ^= 0xff;
        assert!(matches!(
            PolicySampleLedger::decode(&encoded),
            Err(CrabinaryError::CacheCorrupt { .. })
        ));
    }

    /// Property: tag codecs, `ReadOutcome` accessors, `Fixed33`, and `NaN` guard behave deterministically.
    /// Seam: [`RejectionReason`], [`CachePolicyKind`], [`ReadOutcome`], and [`PolicySampleLedger::save_atomic`].
    /// Oracle: exhaustive tag round-trip, `NaN` rejection, and missing `policy_samples.bin` default fallback.
    /// Fault: accepting `NaN` expected uses or crashing on missing `policy_samples.bin`.
    /// Probe: removing `is_finite()` check lets `NaN` enter `BucketStats`.
    #[test]
    fn policy_tags_read_outcome_and_atomic_file_persistence() {
        for tag in 0..=4_u8 {
            let reason = RejectionReason::from_tag(tag).unwrap();
            assert_eq!(reason.as_tag(), tag);
        }
        assert_eq!(RejectionReason::from_tag(99), None);

        for tag in 0..=2_u8 {
            let kind = CachePolicyKind::from_tag(tag).unwrap();
            assert_eq!(kind.as_tag(), tag);
        }
        assert_eq!(CachePolicyKind::from_tag(99), None);

        let stored = ReadOutcome::Stored(42_u32);
        assert!(stored.is_stored());
        assert_eq!(stored.into_stored(), Some(42));
        let omitted: ReadOutcome<u32> = ReadOutcome::IntentionallyOmitted;
        assert!(!omitted.is_stored());
        assert_eq!(omitted.into_stored(), None);

        let mut ledger = PolicySampleLedger::default();
        assert_eq!(ledger.min_samples(), DEFAULT_MIN_POLICY_SAMPLES);
        ledger.record_sample(&CostSample {
            query_kind: "type_of",
            size_bucket: 0,
            expected_uses_h: f64::NAN,
            recompute_cpu_ns: 100,
            validate_read_cpu_ns: 10,
            maintenance_cpu_ns: 10,
            extra_physical_bytes_d: 10,
        });
        assert!(ledger.bucket("type_of", 0).is_none());

        let snap33 = ledger.snapshot_for_build(CachePolicyKind::Fixed33);
        assert_eq!(snap33.kind(), CachePolicyKind::Fixed33);
        assert!(snap33.decide("type_of", 0, 0).should_store);
        assert!(!snap33.decide("optional_mir_dump", 0, 0).should_store);

        let base = std::env::temp_dir().join(format!("crabinary-pol-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("policy_samples.bin");
        assert_eq!(
            PolicySampleLedger::load_or_default(&file).unwrap(),
            PolicySampleLedger::default()
        );
        ledger.save_atomic(&file).unwrap();
        assert_eq!(PolicySampleLedger::load_or_default(&file).unwrap(), ledger);
        let _ = fs::remove_dir_all(&base);
    }
}
