//! Shared cross-module domain types, sealed dependency logs, IPC contracts, and binary locators.

use std::env;
use std::fmt;
use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::error::CrabinaryError;
use crate::wire::{StrListView, WireReader, WireWriter};

/// Fixed 32-byte BLAKE3 digest identifying source bytes, keys, or sealed records.
#[derive(Clone, Copy, PartialEq, Eq, Hash, PartialOrd, Ord, Default)]
pub struct SnapshotHash([u8; 32]);

impl SnapshotHash {
    /// All-zero sentinel digest used only for empty or unset slots.
    pub const ZERO: Self = Self([0_u8; 32]);

    /// Wraps raw 32-byte digest material without hashing.
    #[must_use]
    pub const fn from_bytes(bytes: [u8; 32]) -> Self {
        Self(bytes)
    }

    /// Computes the BLAKE3 digest of `bytes`.
    #[must_use]
    pub fn hash_bytes(bytes: &[u8]) -> Self {
        Self(*blake3::hash(bytes).as_bytes())
    }

    /// Exposes the underlying 32 digest bytes.
    #[must_use]
    pub const fn as_bytes(&self) -> &[u8; 32] {
        &self.0
    }

    /// Parses a 64-character lowercase or uppercase hexadecimal digest.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::InvalidInput`] if the length is not 64 or contains non-hex bytes.
    pub fn from_hex(hex: &str) -> Result<Self, CrabinaryError> {
        let raw = hex.as_bytes();
        if raw.len() != 64 {
            return Err(CrabinaryError::InvalidInput {
                context: "SnapshotHash::from_hex",
                detail: format!("expected 64 hex chars, got {}", raw.len()),
            });
        }
        let mut out = [0_u8; 32];
        for (idx, slot) in out.iter_mut().enumerate() {
            let hi = decode_nibble(raw[idx * 2])?;
            let lo = decode_nibble(raw[idx * 2 + 1])?;
            *slot = (hi << 4) | lo;
        }
        Ok(Self(out))
    }

    /// Appends the 32 digest bytes verbatim to `writer`.
    pub fn encode(self, writer: &mut WireWriter<'_>) {
        writer.write_raw(&self.0);
    }

    /// Reads 32 digest bytes from `reader`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 32 bytes remain.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self(reader.read_array::<32>()?))
    }
}

fn decode_nibble(byte: u8) -> Result<u8, CrabinaryError> {
    match byte {
        b'0'..=b'9' => Ok(byte - b'0'),
        b'a'..=b'f' => Ok(byte - b'a' + 10),
        b'A'..=b'F' => Ok(byte - b'A' + 10),
        _ => Err(CrabinaryError::InvalidInput {
            context: "SnapshotHash::from_hex",
            detail: format!("invalid hex byte 0x{byte:02x}"),
        }),
    }
}

impl fmt::Display for SnapshotHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        for byte in self.0 {
            write!(f, "{byte:02x}")?;
        }
        Ok(())
    }
}

impl fmt::Debug for SnapshotHash {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "SnapshotHash({self})")
    }
}

/// Digest of saved files on disk; distinct from [`UnsavedOverlay`] so overlays cannot enter disk builds.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct SavedDisk(pub SnapshotHash);

/// Session-local unsaved editor text layered over a [`SavedDisk`] snapshot.
///
/// The text digest is computed at construction so callers cannot attach mismatched hashes.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UnsavedOverlay {
    base: SavedDisk,
    session_id: u64,
    document_generation: u64,
    overlay_hash: SnapshotHash,
    path: PathBuf,
    version: i32,
    text: String,
}

impl UnsavedOverlay {
    /// Creates an immutable overlay record and computes its content digest with BLAKE3.
    #[must_use]
    pub fn new(
        base: SavedDisk,
        session_id: u64,
        document_generation: u64,
        path: PathBuf,
        version: i32,
        text: String,
    ) -> Self {
        let overlay_hash = SnapshotHash::hash_bytes(text.as_bytes());
        Self {
            base,
            session_id,
            document_generation,
            overlay_hash,
            path,
            version,
            text,
        }
    }

    /// Returns the saved disk generation this overlay sits on top of.
    #[must_use]
    pub const fn base(&self) -> SavedDisk {
        self.base
    }

    /// Returns the owning editor session identifier.
    #[must_use]
    pub const fn session_id(&self) -> u64 {
        self.session_id
    }

    /// Returns the monotonic open-document generation.
    #[must_use]
    pub const fn document_generation(&self) -> u64 {
        self.document_generation
    }

    /// Returns the BLAKE3 digest of the unsaved document text.
    #[must_use]
    pub const fn overlay_hash(&self) -> SnapshotHash {
        self.overlay_hash
    }

    /// Returns the document path associated with this overlay.
    #[must_use]
    pub fn path(&self) -> &Path {
        &self.path
    }

    /// Returns the LSP document version number.
    #[must_use]
    pub const fn version(&self) -> i32 {
        self.version
    }

    /// Returns the unsaved UTF-8 document text.
    #[must_use]
    pub fn text(&self) -> &str {
        &self.text
    }
}

/// Content hash identifying one effective build configuration (profile, target, features, flags, toolchain).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct ConfigId(pub SnapshotHash);

/// Content hash identifying one build unit (package, target, host role, and [`ConfigId`]).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct UnitId(pub SnapshotHash);

/// Trust boundary controlling execution of project build scripts, procedural macros, and external tools.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub enum WorkspaceTrust {
    /// Syntax-only workspace with no execution of project-supplied code.
    #[default]
    Untrusted,
    /// Explicitly approved workspace carrying scoped execution permissions.
    Trusted(TrustGrant),
}

impl WorkspaceTrust {
    /// Returns the underlying grant when the workspace is trusted.
    #[must_use]
    pub const fn grant(&self) -> Option<&TrustGrant> {
        match self {
            Self::Untrusted => None,
            Self::Trusted(grant) => Some(grant),
        }
    }

    /// Returns `true` when the workspace holds an active [`TrustGrant`].
    #[must_use]
    pub const fn is_trusted(&self) -> bool {
        matches!(self, Self::Trusted(_))
    }
}

/// Explicit permission token authorizing external execution inside a single workspace root.
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct TrustGrant {
    /// Canonical workspace root directory covered by this grant.
    pub workspace_root: PathBuf,
    capabilities: u8,
}

impl TrustGrant {
    /// Bit authorizing execution of `build.rs` build scripts.
    pub const BUILD_SCRIPTS: u8 = 1 << 0;
    /// Bit authorizing loading and execution of procedural macros.
    pub const PROC_MACROS: u8 = 1 << 1;
    /// Bit authorizing workspace-selected external formatters and tools.
    pub const EXTERNAL_TOOLS: u8 = 1 << 2;
    /// Mask authorizing all three external execution classes.
    pub const ALL: u8 = Self::BUILD_SCRIPTS | Self::PROC_MACROS | Self::EXTERNAL_TOOLS;

    /// Constructs a grant restricted to the recognized bits in `capabilities`.
    #[must_use]
    pub fn with_capabilities(workspace_root: PathBuf, capabilities: u8) -> Self {
        Self {
            workspace_root,
            capabilities: capabilities & Self::ALL,
        }
    }

    /// Constructs a grant permitting build scripts, procedural macros, and external tools.
    #[must_use]
    pub fn full(workspace_root: PathBuf) -> Self {
        Self::with_capabilities(workspace_root, Self::ALL)
    }

    /// Returns `true` when build scripts may run.
    #[must_use]
    pub const fn allows_build_scripts(&self) -> bool {
        self.capabilities & Self::BUILD_SCRIPTS != 0
    }

    /// Returns `true` when procedural macros may run.
    #[must_use]
    pub const fn allows_proc_macros(&self) -> bool {
        self.capabilities & Self::PROC_MACROS != 0
    }

    /// Returns `true` when external project tools may run.
    #[must_use]
    pub const fn allows_external_tools(&self) -> bool {
        self.capabilities & Self::EXTERNAL_TOOLS != 0
    }

    /// Returns the raw sanitized capability bitmask.
    #[must_use]
    pub const fn capabilities(&self) -> u8 {
        self.capabilities
    }
}

/// Version identifier for the development-mode code generation policy in `SPEC.md` Section 5.1.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, PartialOrd, Ord)]
pub struct DevPolicyVersion(pub u32);

impl DevPolicyVersion {
    /// Sentinel selecting the unmodified reference code generation path.
    pub const DISABLED: Self = Self(0);
    /// Initial Stage 3 policy covering Passes A through E on native Linux `x86_64`.
    pub const V1: Self = Self(1);

    /// Returns `true` when a non-zero policy version is active.
    #[must_use]
    pub const fn is_enabled(self) -> bool {
        self.0 > 0
    }
}

/// Validated bitmask selecting `SPEC.md` Section 5.2 development-mode MIR passes A through E.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct PassMask(u8);

impl PassMask {
    /// No development-policy passes enabled.
    pub const NONE: Self = Self(0);
    /// Pass A: single-use copy propagation and constant-branch simplification.
    pub const PASS_A: Self = Self(1 << 0);
    /// Pass B: bounded direct inlining of small wrappers and iterator adapters.
    pub const PASS_B: Self = Self(1 << 1);
    /// Pass C: non-escaping local SSA promotion.
    pub const PASS_C: Self = Self(1 << 2);
    /// Pass D: dominated duplicate comparison and bounds-check elimination.
    pub const PASS_D: Self = Self(1 << 3);
    /// Pass E: local post-inline branch cleanup and debug-location verification.
    pub const PASS_E: Self = Self(1 << 4);
    /// All five Section 5.2 passes enabled.
    pub const ALL: Self = Self(0b0001_1111);

    /// Validates `bits`, rejecting any unrecognized upper bit outside `ALL`.
    #[must_use]
    pub const fn from_bits(bits: u8) -> Option<Self> {
        if bits & !Self::ALL.0 == 0 {
            Some(Self(bits))
        } else {
            None
        }
    }

    /// Returns the raw 5-bit pass mask.
    #[must_use]
    pub const fn bits(self) -> u8 {
        self.0
    }

    /// Returns `true` when every bit set in `other` is also set in `self`.
    #[must_use]
    pub const fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }

    /// Returns the union of two pass masks.
    #[must_use]
    pub const fn union(self, other: Self) -> Self {
        Self(self.0 | other.0)
    }

    /// Returns `self` with every bit in `other` cleared.
    #[must_use]
    pub const fn without(self, other: Self) -> Self {
        Self(self.0 & !other.0)
    }

    /// Returns `true` when zero passes are selected.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.0 == 0
    }
}

/// Recorded cause for routing a unit or workspace to the reference toolchain path.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum FallbackReason {
    /// Development policy was explicitly set to version 0.
    PolicyDisabled = 0,
    /// Target triple is outside native Linux `x86_64`.
    UnsupportedTarget = 1,
    /// User overrode `opt-level` away from the default development level 0.
    UserOptLevelOverride = 2,
    /// Unit is a host `build.rs` executable.
    HostBuildScript = 3,
    /// Unit is a host procedural-macro crate.
    HostProcMacro = 4,
    /// Unit crosses an external ABI boundary excluded by Section 5.1.
    ExternalAbiBoundary = 5,
    /// Explicit link-time optimization was requested.
    ExplicitLto = 6,
    /// Coverage instrumentation or a sanitizer is enabled.
    InstrumentationEnabled = 7,
    /// Release profile keeps the reference LLVM pipeline unchanged.
    ReleaseProfile = 8,
    /// An unclassified compiler flag prevented safe reuse or policy selection.
    UnclassifiedFlag = 9,
    /// Manifest or Cargo configuration uses a feature outside native planning.
    UnsupportedCargoFeature = 10,
    /// Generator inputs could not be proven complete.
    ExternalGeneratorUnverified = 11,
    /// Unit or flag is excluded for measured compatibility reasons.
    CompatibilityExclusion = 12,
}

impl FallbackReason {
    /// Returns the stable wire discriminant byte.
    #[must_use]
    pub const fn as_tag(self) -> u8 {
        self as u8
    }

    /// Decodes a wire discriminant byte into a [`FallbackReason`].
    #[must_use]
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::PolicyDisabled),
            1 => Some(Self::UnsupportedTarget),
            2 => Some(Self::UserOptLevelOverride),
            3 => Some(Self::HostBuildScript),
            4 => Some(Self::HostProcMacro),
            5 => Some(Self::ExternalAbiBoundary),
            6 => Some(Self::ExplicitLto),
            7 => Some(Self::InstrumentationEnabled),
            8 => Some(Self::ReleaseProfile),
            9 => Some(Self::UnclassifiedFlag),
            10 => Some(Self::UnsupportedCargoFeature),
            11 => Some(Self::ExternalGeneratorUnverified),
            12 => Some(Self::CompatibilityExclusion),
            _ => None,
        }
    }
}

impl fmt::Display for FallbackReason {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        let label = match self {
            Self::PolicyDisabled => "policy-disabled",
            Self::UnsupportedTarget => "unsupported-target",
            Self::UserOptLevelOverride => "user-opt-level-override",
            Self::HostBuildScript => "host-build-script",
            Self::HostProcMacro => "host-proc-macro",
            Self::ExternalAbiBoundary => "external-abi-boundary",
            Self::ExplicitLto => "explicit-lto",
            Self::InstrumentationEnabled => "instrumentation-enabled",
            Self::ReleaseProfile => "release-profile",
            Self::UnclassifiedFlag => "unclassified-flag",
            Self::UnsupportedCargoFeature => "unsupported-cargo-feature",
            Self::ExternalGeneratorUnverified => "external-generator-unverified",
            Self::CompatibilityExclusion => "compatibility-exclusion",
        };
        f.write_str(label)
    }
}

/// Exclusive code generation route selected before emitting metadata (`SPEC.md` 5.1).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CodegenPath {
    /// Unmodified reference `rustc` path accompanied by the mandatory reason.
    Reference(FallbackReason),
    /// Section 5.2 development-policy path identified by version and pass mask.
    DevPolicy {
        /// Policy version recorded in the object cache key.
        version: DevPolicyVersion,
        /// Subset of Passes A through E permitted for the unit.
        passes: PassMask,
    },
}

impl CodegenPath {
    /// Encodes the selected path into `writer`.
    pub fn encode(self, writer: &mut WireWriter<'_>) {
        match self {
            Self::Reference(reason) => {
                writer.write_u8(0);
                writer.write_u8(reason.as_tag());
            }
            Self::DevPolicy { version, passes } => {
                writer.write_u8(1);
                writer.write_u32(version.0);
                writer.write_u8(passes.bits());
            }
        }
    }

    /// Decodes a validated [`CodegenPath`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error if the tag, fallback reason, or pass mask bits are invalid.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        match reader.read_u8()? {
            0 => {
                let tag = reader.read_u8()?;
                let reason =
                    FallbackReason::from_tag(tag).ok_or(CrabinaryError::WireInvalidTag {
                        kind: "FallbackReason",
                        tag,
                    })?;
                Ok(Self::Reference(reason))
            }
            1 => {
                let version = DevPolicyVersion(reader.read_u32()?);
                let bits = reader.read_u8()?;
                let passes = PassMask::from_bits(bits).ok_or(CrabinaryError::WireInvalidTag {
                    kind: "PassMask",
                    tag: bits,
                })?;
                Ok(Self::DevPolicy { version, passes })
            }
            tag => Err(CrabinaryError::WireInvalidTag {
                kind: "CodegenPath",
                tag,
            }),
        }
    }
}

/// Classification of one recorded input read used for `I04` and `I05` ordered validation.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum DepReadKind {
    /// Rust source file read from disk.
    SourceFile = 0,
    /// File read through `include!`, `include_str!`, or `include_bytes!`.
    IncludedFile = 1,
    /// Present environment variable read by a crate or generator.
    EnvVar = 2,
    /// Directory listing affecting module or test discovery.
    DirectoryEntry = 3,
    /// Successful name resolution lookup.
    NameResolution = 4,
    /// Unsuccessful name search (`I04`).
    NegativeNameLookup = 5,
    /// Macro expansion output or hygiene context.
    MacroExpansion = 6,
    /// Trait obligation evaluation result.
    TraitObligation = 7,
    /// Upstream `--extern` crate semantic summary.
    UpstreamExtern = 8,
    /// File emitted by a `build.rs` script.
    BuildScriptOutput = 9,
    /// Ordered `cargo::` / `cargo:` directive emitted by a build script.
    GeneratorDirective = 10,
    /// Effective `--cfg` condition.
    CfgFlag = 11,
    /// Source line or column position (`I04`).
    SourcePosition = 12,
    /// Probed file path that did not exist.
    AbsentFile = 13,
    /// Probed environment variable that was unset.
    AbsentEnvVar = 14,
}

impl DepReadKind {
    /// Returns the stable wire discriminant byte.
    #[must_use]
    pub const fn as_tag(self) -> u8 {
        self as u8
    }

    /// Decodes a wire discriminant byte into a [`DepReadKind`].
    #[must_use]
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::SourceFile),
            1 => Some(Self::IncludedFile),
            2 => Some(Self::EnvVar),
            3 => Some(Self::DirectoryEntry),
            4 => Some(Self::NameResolution),
            5 => Some(Self::NegativeNameLookup),
            6 => Some(Self::MacroExpansion),
            7 => Some(Self::TraitObligation),
            8 => Some(Self::UpstreamExtern),
            9 => Some(Self::BuildScriptOutput),
            10 => Some(Self::GeneratorDirective),
            11 => Some(Self::CfgFlag),
            12 => Some(Self::SourcePosition),
            13 => Some(Self::AbsentFile),
            14 => Some(Self::AbsentEnvVar),
            _ => None,
        }
    }
}

/// Borrowed record of a single ordered positive or negative dependency lookup.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct DepReadEntry<'a> {
    /// Category of input consulted.
    pub kind: DepReadKind,
    /// Canonical path, variable name, or stable definition key.
    pub key: &'a str,
    /// Observed value digest, or `None` for negative/absent lookups.
    pub value_hash: Option<SnapshotHash>,
}

/// Immutable, content-hashed binary log of ordered dependency reads (`SPEC.md` `I04`, `I05`).
///
/// Iteration borrows `&str` keys directly from the flat backing buffer without allocating.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct SealedReadLog {
    bytes: Vec<u8>,
    count: usize,
    digest: SnapshotHash,
}

impl SealedReadLog {
    /// Creates an empty sealed read log.
    #[must_use]
    pub fn empty() -> Self {
        Self {
            bytes: Vec::new(),
            count: 0,
            digest: SnapshotHash::hash_bytes(&[]),
        }
    }

    /// Appends one entry into a caller-owned staging buffer prior to calling [`Self::seal`].
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if `entry.key` exceeds `u32::MAX`.
    pub fn append_entry(buf: &mut Vec<u8>, entry: &DepReadEntry<'_>) -> Result<(), CrabinaryError> {
        let mut writer = WireWriter::new(buf);
        writer.write_u8(entry.kind.as_tag());
        writer.write_str(entry.key)?;
        match entry.value_hash {
            Some(hash) => {
                writer.write_bool(true);
                hash.encode(&mut writer);
            }
            None => writer.write_bool(false),
        }
        Ok(())
    }

    /// Validates an encoded staging buffer and seals it with its BLAKE3 digest.
    ///
    /// # Errors
    ///
    /// Returns a wire error if any entry has an unknown kind tag, bad UTF-8, or truncation.
    pub fn seal(bytes: Vec<u8>) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(&bytes);
        let mut count = 0_usize;
        while !reader.is_empty() {
            let _ = decode_dep_entry(&mut reader)?;
            count += 1;
        }
        let digest = SnapshotHash::hash_bytes(&bytes);
        Ok(Self {
            bytes,
            count,
            digest,
        })
    }

    /// Encodes a slice of ordered entries directly into a sealed log.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any key exceeds `u32::MAX`.
    pub fn from_entries(entries: &[DepReadEntry<'_>]) -> Result<Self, CrabinaryError> {
        let mut bytes = Vec::new();
        for entry in entries {
            Self::append_entry(&mut bytes, entry)?;
        }
        let digest = SnapshotHash::hash_bytes(&bytes);
        Ok(Self {
            bytes,
            count: entries.len(),
            digest,
        })
    }

    /// Returns the BLAKE3 digest covering all encoded entries and their order.
    #[must_use]
    pub const fn digest(&self) -> SnapshotHash {
        self.digest
    }

    /// Returns the raw encoded byte payload.
    #[must_use]
    pub fn as_bytes(&self) -> &[u8] {
        &self.bytes
    }

    /// Returns the number of recorded entries.
    #[must_use]
    pub const fn len(&self) -> usize {
        self.count
    }

    /// Returns `true` when zero entries were recorded.
    #[must_use]
    pub const fn is_empty(&self) -> bool {
        self.count == 0
    }

    /// Iterates over entries in original read order without heap allocations.
    #[must_use]
    pub fn iter(&self) -> DepReadIter<'_> {
        DepReadIter {
            reader: WireReader::new(&self.bytes),
        }
    }

    /// Evaluates `current_value` strictly in read order and stops at the first changed entry (`I05`).
    ///
    /// Returning `None` from `current_value` marks an entry unverifiable and triggers stop-on-mismatch.
    pub fn first_changed<'a, F>(&'a self, mut current_value: F) -> Option<(usize, DepReadEntry<'a>)>
    where
        F: FnMut(&DepReadEntry<'a>) -> Option<Option<SnapshotHash>>,
    {
        for (index, entry) in self.iter().enumerate() {
            if current_value(&entry) != Some(entry.value_hash) {
                return Some((index, entry));
            }
        }
        None
    }

    /// Encodes the sealed log payload into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the payload exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_bytes(&self.bytes)
    }

    /// Decodes and validates a sealed read log from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error if the frame is truncated or contains malformed entries.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        let bytes = reader.read_bytes()?.to_vec();
        Self::seal(bytes)
    }
}

fn decode_dep_entry<'a>(reader: &mut WireReader<'a>) -> Result<DepReadEntry<'a>, CrabinaryError> {
    let tag = reader.read_u8()?;
    let kind = DepReadKind::from_tag(tag).ok_or(CrabinaryError::WireInvalidTag {
        kind: "DepReadKind",
        tag,
    })?;
    let key = reader.read_str()?;
    let value_hash = if reader.read_bool()? {
        Some(SnapshotHash::decode(reader)?)
    } else {
        None
    };
    Ok(DepReadEntry {
        kind,
        key,
        value_hash,
    })
}

impl<'a> IntoIterator for &'a SealedReadLog {
    type Item = DepReadEntry<'a>;
    type IntoIter = DepReadIter<'a>;

    fn into_iter(self) -> Self::IntoIter {
        self.iter()
    }
}

/// Zero-allocation iterator over a validated [`SealedReadLog`].
#[derive(Clone, Debug)]
pub struct DepReadIter<'a> {
    reader: WireReader<'a>,
}

impl<'a> Iterator for DepReadIter<'a> {
    type Item = DepReadEntry<'a>;

    fn next(&mut self) -> Option<Self::Item> {
        if self.reader.is_empty() {
            return None;
        }
        decode_dep_entry(&mut self.reader).ok()
    }
}

/// Semantic contract fingerprint required beyond public signatures (`SPEC.md` `I09`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct I09Summary {
    /// Fingerprint of emitted crate metadata.
    pub metadata_hash: SnapshotHash,
    /// Fingerprint of type layouts.
    pub layout_hash: SnapshotHash,
    /// Fingerprint of inferred auto traits (`Send`, `Sync`, `Unpin`, and similar).
    pub auto_traits_hash: SnapshotHash,
    /// Fingerprint of evaluated constants exposed to dependents.
    pub const_eval_hash: SnapshotHash,
    /// Fingerprint of generic item bodies exported for monomorphization.
    pub generic_bodies_hash: SnapshotHash,
    /// Fingerprint of inlineable bodies exported for cross-crate inlining.
    pub inline_bodies_hash: SnapshotHash,
    /// Fingerprint of virtual method tables.
    pub vtable_hash: SnapshotHash,
}

impl I09Summary {
    /// Computes one combined BLAKE3 digest across all seven `I09` fields.
    #[must_use]
    pub fn combined_hash(&self) -> SnapshotHash {
        let mut hasher = blake3::Hasher::new();
        hasher.update(self.metadata_hash.as_bytes());
        hasher.update(self.layout_hash.as_bytes());
        hasher.update(self.auto_traits_hash.as_bytes());
        hasher.update(self.const_eval_hash.as_bytes());
        hasher.update(self.generic_bodies_hash.as_bytes());
        hasher.update(self.inline_bodies_hash.as_bytes());
        hasher.update(self.vtable_hash.as_bytes());
        SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
    }

    /// Writes all seven component digests to `writer`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) {
        self.metadata_hash.encode(writer);
        self.layout_hash.encode(writer);
        self.auto_traits_hash.encode(writer);
        self.const_eval_hash.encode(writer);
        self.generic_bodies_hash.encode(writer);
        self.inline_bodies_hash.encode(writer);
        self.vtable_hash.encode(writer);
    }

    /// Reads all seven component digests from `reader`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 224 bytes remain.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            metadata_hash: SnapshotHash::decode(reader)?,
            layout_hash: SnapshotHash::decode(reader)?,
            auto_traits_hash: SnapshotHash::decode(reader)?,
            const_eval_hash: SnapshotHash::decode(reader)?,
            generic_bodies_hash: SnapshotHash::decode(reader)?,
            inline_bodies_hash: SnapshotHash::decode(reader)?,
            vtable_hash: SnapshotHash::decode(reader)?,
        })
    }
}

/// Object-level reuse fingerprint covering monomorphic instances and companion files (`SPEC.md` `I10`).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash, Default)]
pub struct I10Summary {
    /// Fingerprint of generated monomorphic instances.
    pub instances_hash: SnapshotHash,
    /// Fingerprint of ownership for duplicate definitions.
    pub ownership_hash: SnapshotHash,
    /// Fingerprint of symbol linkage attributes.
    pub linkage_hash: SnapshotHash,
    /// Fingerprint of exported and referenced symbol names.
    pub symbols_hash: SnapshotHash,
    /// Fingerprint of mandatory companion files such as `.dwo` and `.rmeta`.
    pub companions_hash: SnapshotHash,
}

impl I10Summary {
    /// Computes one combined BLAKE3 digest across all five `I10` fields.
    #[must_use]
    pub fn combined_hash(&self) -> SnapshotHash {
        let mut hasher = blake3::Hasher::new();
        hasher.update(self.instances_hash.as_bytes());
        hasher.update(self.ownership_hash.as_bytes());
        hasher.update(self.linkage_hash.as_bytes());
        hasher.update(self.symbols_hash.as_bytes());
        hasher.update(self.companions_hash.as_bytes());
        SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
    }

    /// Writes all five component digests to `writer`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) {
        self.instances_hash.encode(writer);
        self.ownership_hash.encode(writer);
        self.linkage_hash.encode(writer);
        self.symbols_hash.encode(writer);
        self.companions_hash.encode(writer);
    }

    /// Reads all five component digests from `reader`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 160 bytes remain.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            instances_hash: SnapshotHash::decode(reader)?,
            ownership_hash: SnapshotHash::decode(reader)?,
            linkage_hash: SnapshotHash::decode(reader)?,
            symbols_hash: SnapshotHash::decode(reader)?,
            companions_hash: SnapshotHash::decode(reader)?,
        })
    }
}

/// Outcome recorded for one stage in a [`WorkExplanationRecord`] (`SPEC.md` 4.2, 8).
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ReuseDecision {
    /// Stored generation matched directly on both `K1` and `K2`.
    CacheHit = 0,
    /// Upstream work ran, but the semantic summary stayed unchanged so consumers stayed valid.
    EarlyCutoffValidated = 1,
    /// Request subscribed to an equivalent in-flight coordinator task.
    SharedActiveTask = 2,
    /// No matching candidate existed in the cache.
    RecomputedCacheMiss = 3,
    /// Ordered read-log validation found a changed or unverifiable input.
    RecomputedInputChanged = 4,
    /// Cache kept validation data only and intentionally omitted the optional value.
    RecomputedOmittedValue = 5,
    /// Stored bundle was missing or damaged and was isolated before recomputation.
    RecomputedCorruptIsolated = 6,
    /// Concurrent writers disagreed on deterministic bytes; both were isolated.
    RecomputedConflictIsolated = 7,
    /// Stage fell back to the reference toolchain path.
    RecomputedFallback = 8,
    /// Caller explicitly requested full validation without reuse.
    RecomputedForced = 9,
}

impl ReuseDecision {
    /// Returns the stable wire discriminant byte.
    #[must_use]
    pub const fn as_tag(self) -> u8 {
        self as u8
    }

    /// Decodes a wire discriminant byte into a [`ReuseDecision`].
    #[must_use]
    pub const fn from_tag(tag: u8) -> Option<Self> {
        match tag {
            0 => Some(Self::CacheHit),
            1 => Some(Self::EarlyCutoffValidated),
            2 => Some(Self::SharedActiveTask),
            3 => Some(Self::RecomputedCacheMiss),
            4 => Some(Self::RecomputedInputChanged),
            5 => Some(Self::RecomputedOmittedValue),
            6 => Some(Self::RecomputedCorruptIsolated),
            7 => Some(Self::RecomputedConflictIsolated),
            8 => Some(Self::RecomputedFallback),
            9 => Some(Self::RecomputedForced),
            _ => None,
        }
    }
}

/// Structured audit record explaining why a stage ran or reused cached output (`SPEC.md` 8).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct WorkExplanationRecord {
    /// Identifier of the originating CLI or editor request.
    pub request_id: u64,
    /// Build unit affected by the decision.
    pub unit_id: UnitId,
    /// Stage name matching `SPEC.md` 4.1 (for example `semantic`, `object`, `link`).
    pub stage: String,
    /// First input whose change triggered work, or `None` when the cause is unknown.
    pub first_changed_input: Option<String>,
    /// Full causal dependency chain starting at `first_changed_input`.
    pub change_path: Vec<String>,
    /// Reuse or recomputation decision reached for this stage.
    pub decision: ReuseDecision,
    /// Optional reason when execution used the reference fallback path.
    pub fallback: Option<FallbackReason>,
    /// CPU time consumed by the stage.
    pub cpu_time: Duration,
    /// Wall-clock elapsed time consumed by the stage.
    pub elapsed_time: Duration,
    /// Net additional physical bytes written by the stage.
    pub additional_bytes: u64,
}

impl WorkExplanationRecord {
    /// Encodes the record into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if a string or path list exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_u64(self.request_id);
        self.unit_id.0.encode(writer);
        writer.write_str(&self.stage)?;
        writer.write_opt_str(self.first_changed_input.as_deref())?;
        writer.write_count(self.change_path.len())?;
        for hop in &self.change_path {
            writer.write_str(hop)?;
        }
        writer.write_u8(self.decision.as_tag());
        match self.fallback {
            Some(reason) => {
                writer.write_bool(true);
                writer.write_u8(reason.as_tag());
            }
            None => writer.write_bool(false),
        }
        write_duration(self.cpu_time, writer);
        write_duration(self.elapsed_time, writer);
        writer.write_u64(self.additional_bytes);
        Ok(())
    }

    /// Decodes a [`WorkExplanationRecord`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid UTF-8, or unknown tags.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        let request_id = reader.read_u64()?;
        let unit_id = UnitId(SnapshotHash::decode(reader)?);
        let stage = reader.read_str()?.to_owned();
        let first_changed_input = reader.read_opt_str()?.map(str::to_owned);
        let hop_count = reader.read_count()?;
        let mut change_path = Vec::with_capacity(hop_count.min(reader.remaining_len() / 4));
        for _ in 0..hop_count {
            change_path.push(reader.read_str()?.to_owned());
        }
        let decision_tag = reader.read_u8()?;
        let decision =
            ReuseDecision::from_tag(decision_tag).ok_or(CrabinaryError::WireInvalidTag {
                kind: "ReuseDecision",
                tag: decision_tag,
            })?;
        let fallback = if reader.read_bool()? {
            let reason_tag = reader.read_u8()?;
            Some(
                FallbackReason::from_tag(reason_tag).ok_or(CrabinaryError::WireInvalidTag {
                    kind: "FallbackReason",
                    tag: reason_tag,
                })?,
            )
        } else {
            None
        };
        let cpu_time = read_duration(reader)?;
        let elapsed_time = read_duration(reader)?;
        let additional_bytes = reader.read_u64()?;
        Ok(Self {
            request_id,
            unit_id,
            stage,
            first_changed_input,
            change_path,
            decision,
            fallback,
            cpu_time,
            elapsed_time,
            additional_bytes,
        })
    }

    /// Formats a single-line summary naming `"unknown"` when no input cause was recorded.
    #[must_use]
    pub fn first_cause_summary(&self) -> String {
        let cause = self.first_changed_input.as_deref().unwrap_or("unknown");
        format!(
            "req={} unit={} stage={} decision={:?} cause={} elapsed_us={} cpu_us={} bytes={}",
            self.request_id,
            self.unit_id.0,
            self.stage,
            self.decision,
            cause,
            self.elapsed_time.as_micros(),
            self.cpu_time.as_micros(),
            self.additional_bytes,
        )
    }
}

fn write_duration(duration: Duration, writer: &mut WireWriter<'_>) {
    writer.write_u64(duration.as_secs());
    writer.write_u32(duration.subsec_nanos());
}

fn read_duration(reader: &mut WireReader<'_>) -> Result<Duration, CrabinaryError> {
    let secs = reader.read_u64()?;
    let nanos = reader.read_u32()?;
    if nanos >= 1_000_000_000 {
        return Err(CrabinaryError::WireLengthExceeded {
            length: nanos as usize,
            limit: 999_999_999,
        });
    }
    Ok(Duration::new(secs, nanos))
}

/// Borrowed compilation request accepting only [`SavedDisk`] snapshots.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct CompileUnitRequest<'a> {
    /// Unit identity being compiled.
    pub unit_id: UnitId,
    /// Effective configuration identity.
    pub config_id: ConfigId,
    /// Saved disk snapshot digest (unsaved overlays are rejected at compile time).
    pub snapshot: SavedDisk,
    /// Selected code generation path.
    pub codegen_path: CodegenPath,
    /// Rust crate identifier.
    pub crate_name: &'a str,
    /// Path to the crate root source file.
    pub crate_root: &'a str,
    /// Output directory for emitted artifacts.
    pub out_dir: &'a str,
    /// Comma-separated `--emit` value requested from `rustc`.
    pub emit_kind: &'a str,
    /// Optional sysroot override.
    pub sysroot: Option<&'a str>,
    /// Additional validated `rustc` arguments.
    pub rustc_args: StrListView<'a>,
    /// Alternating environment variable key and value strings.
    pub env_pairs: StrListView<'a>,
    /// Alternating extern crate name and artifact path strings.
    pub extern_rlibs: StrListView<'a>,
    /// Whether to repack `.rlib` SVH metadata when `I09` stayed unchanged.
    pub repack_svh: bool,
    /// Whether to run metadata and diagnostic checking without emitting native objects.
    pub check_only: bool,
}

/// Editor query dispatched against an unsaved overlay document.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum OverlayQuery<'a> {
    /// Syntax diagnostics from the lossless syntax tree.
    SyntaxDiagnostics,
    /// Semantic diagnostics over the overlay plus published disk facts.
    SemanticDiagnostics,
    /// Hierarchical document symbols.
    DocumentSymbols,
    /// Hover information at a UTF-8 byte offset.
    Hover {
        /// Zero-based UTF-8 byte offset within the document text.
        byte_offset: u32,
    },
    /// Go-to-definition at a UTF-8 byte offset.
    Definition {
        /// Zero-based UTF-8 byte offset within the document text.
        byte_offset: u32,
    },
    /// Code completion at a UTF-8 byte offset.
    Completion {
        /// Zero-based UTF-8 byte offset within the document text.
        byte_offset: u32,
    },
    /// Find references at a UTF-8 byte offset.
    References {
        /// Zero-based UTF-8 byte offset within the document text.
        byte_offset: u32,
    },
    /// Rename symbol at a UTF-8 byte offset to `new_name`.
    Rename {
        /// Zero-based UTF-8 byte offset within the document text.
        byte_offset: u32,
        /// Replacement identifier requested by the editor.
        new_name: &'a str,
    },
    /// Workspace-wide symbol search.
    WorkspaceSymbols {
        /// Substring or fuzzy query supplied by the client.
        query: &'a str,
    },
    /// Signature help at a UTF-8 byte offset.
    SignatureHelp {
        /// Zero-based UTF-8 byte offset within the document text.
        byte_offset: u32,
    },
    /// Full-document semantic tokens.
    SemanticTokens,
    /// Full-document inlay hints.
    InlayHints,
}

impl<'a> OverlayQuery<'a> {
    fn encode(self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        match self {
            Self::SyntaxDiagnostics => writer.write_u8(0),
            Self::SemanticDiagnostics => writer.write_u8(1),
            Self::DocumentSymbols => writer.write_u8(2),
            Self::Hover { byte_offset } => write_offset_query(3, byte_offset, writer),
            Self::Definition { byte_offset } => write_offset_query(4, byte_offset, writer),
            Self::Completion { byte_offset } => write_offset_query(5, byte_offset, writer),
            Self::References { byte_offset } => write_offset_query(6, byte_offset, writer),
            Self::Rename {
                byte_offset,
                new_name,
            } => {
                write_offset_query(7, byte_offset, writer);
                writer.write_str(new_name)?;
            }
            Self::WorkspaceSymbols { query } => {
                writer.write_u8(8);
                writer.write_str(query)?;
            }
            Self::SignatureHelp { byte_offset } => write_offset_query(9, byte_offset, writer),
            Self::SemanticTokens => writer.write_u8(10),
            Self::InlayHints => writer.write_u8(11),
        }
        Ok(())
    }

    fn decode(reader: &mut WireReader<'a>) -> Result<Self, CrabinaryError> {
        match reader.read_u8()? {
            0 => Ok(Self::SyntaxDiagnostics),
            1 => Ok(Self::SemanticDiagnostics),
            2 => Ok(Self::DocumentSymbols),
            3 => Ok(Self::Hover {
                byte_offset: reader.read_u32()?,
            }),
            4 => Ok(Self::Definition {
                byte_offset: reader.read_u32()?,
            }),
            5 => Ok(Self::Completion {
                byte_offset: reader.read_u32()?,
            }),
            6 => Ok(Self::References {
                byte_offset: reader.read_u32()?,
            }),
            7 => Ok(Self::Rename {
                byte_offset: reader.read_u32()?,
                new_name: reader.read_str()?,
            }),
            8 => Ok(Self::WorkspaceSymbols {
                query: reader.read_str()?,
            }),
            9 => Ok(Self::SignatureHelp {
                byte_offset: reader.read_u32()?,
            }),
            10 => Ok(Self::SemanticTokens),
            11 => Ok(Self::InlayHints),
            tag => Err(CrabinaryError::WireInvalidTag {
                kind: "OverlayQuery",
                tag,
            }),
        }
    }
}

fn write_offset_query(tag: u8, byte_offset: u32, writer: &mut WireWriter<'_>) {
    writer.write_u8(tag);
    writer.write_u32(byte_offset);
}

/// Borrowed editor inspection request operating on an unsaved document snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct InspectOverlayRequest<'a> {
    /// Owning LSP session identifier.
    pub session_id: u64,
    /// Per-session request identifier.
    pub request_id: u64,
    /// Open-document generation number.
    pub document_generation: u64,
    /// Base saved snapshot hash.
    pub base: SavedDisk,
    /// Digest of `document_text`.
    pub overlay_hash: SnapshotHash,
    /// Path of the open document.
    pub document_path: &'a str,
    /// LSP document version.
    pub document_version: i32,
    /// Full UTF-8 unsaved document text.
    pub document_text: &'a str,
    /// Workspace root directory.
    pub workspace_root: &'a str,
    /// Whether the session holds workspace trust for external expansion.
    pub trusted: bool,
    /// `rustc` arguments describing the owning unit.
    pub rustc_args: StrListView<'a>,
    /// Specific editor query to answer.
    pub query: OverlayQuery<'a>,
}

/// Zero-copy binary IPC request sent from `crabinary` to `crabinary-rustc-1-100`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum AdapterRequest<'a> {
    /// Liveness check returning the same `nonce`.
    Ping {
        /// Caller-chosen round-trip token.
        nonce: u64,
    },
    /// Compile or check one saved-disk build unit.
    CompileUnit(CompileUnitRequest<'a>),
    /// Answer a syntax or semantic query on an unsaved editor document.
    InspectOverlay(InspectOverlayRequest<'a>),
    /// Inspect version-specific Cargo 1.100.1 directories for a workspace.
    ProbeCargoLayout {
        /// Workspace root path.
        workspace_root: &'a str,
        /// Optional `CARGO_HOME` override.
        cargo_home: Option<&'a str>,
        /// Whether to populate missing registry sources or `Cargo.lock`.
        fetch_if_missing: bool,
    },
    /// Ask the adapter worker loop to exit cleanly.
    Shutdown,
}

impl<'a> AdapterRequest<'a> {
    /// Encodes the request into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        match self {
            Self::Ping { nonce } => {
                writer.write_u8(0);
                writer.write_u64(*nonce);
            }
            Self::CompileUnit(req) => {
                writer.write_u8(1);
                encode_compile_unit(req, writer)?;
            }
            Self::InspectOverlay(req) => {
                writer.write_u8(2);
                encode_inspect_overlay(req, writer)?;
            }
            Self::ProbeCargoLayout {
                workspace_root,
                cargo_home,
                fetch_if_missing,
            } => {
                writer.write_u8(3);
                writer.write_str(workspace_root)?;
                writer.write_opt_str(*cargo_home)?;
                writer.write_bool(*fetch_if_missing);
            }
            Self::Shutdown => writer.write_u8(4),
        }
        Ok(())
    }

    /// Decodes a request borrowing all strings and views directly from `reader` with zero allocation.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid UTF-8, or unknown tags.
    pub fn decode(reader: &mut WireReader<'a>) -> Result<Self, CrabinaryError> {
        match reader.read_u8()? {
            0 => Ok(Self::Ping {
                nonce: reader.read_u64()?,
            }),
            1 => Ok(Self::CompileUnit(decode_compile_unit(reader)?)),
            2 => Ok(Self::InspectOverlay(decode_inspect_overlay(reader)?)),
            3 => Ok(Self::ProbeCargoLayout {
                workspace_root: reader.read_str()?,
                cargo_home: reader.read_opt_str()?,
                fetch_if_missing: reader.read_bool()?,
            }),
            4 => Ok(Self::Shutdown),
            tag => Err(CrabinaryError::WireInvalidTag {
                kind: "AdapterRequest",
                tag,
            }),
        }
    }
}

fn encode_compile_unit(
    req: &CompileUnitRequest<'_>,
    writer: &mut WireWriter<'_>,
) -> Result<(), CrabinaryError> {
    req.unit_id.0.encode(writer);
    req.config_id.0.encode(writer);
    req.snapshot.0.encode(writer);
    req.codegen_path.encode(writer);
    writer.write_str(req.crate_name)?;
    writer.write_str(req.crate_root)?;
    writer.write_str(req.out_dir)?;
    writer.write_str(req.emit_kind)?;
    writer.write_opt_str(req.sysroot)?;
    req.rustc_args.encode_into(writer)?;
    req.env_pairs.encode_into(writer)?;
    req.extern_rlibs.encode_into(writer)?;
    writer.write_bool(req.repack_svh);
    writer.write_bool(req.check_only);
    Ok(())
}

fn decode_compile_unit<'a>(
    reader: &mut WireReader<'a>,
) -> Result<CompileUnitRequest<'a>, CrabinaryError> {
    Ok(CompileUnitRequest {
        unit_id: UnitId(SnapshotHash::decode(reader)?),
        config_id: ConfigId(SnapshotHash::decode(reader)?),
        snapshot: SavedDisk(SnapshotHash::decode(reader)?),
        codegen_path: CodegenPath::decode(reader)?,
        crate_name: reader.read_str()?,
        crate_root: reader.read_str()?,
        out_dir: reader.read_str()?,
        emit_kind: reader.read_str()?,
        sysroot: reader.read_opt_str()?,
        rustc_args: StrListView::decode(reader)?,
        env_pairs: StrListView::decode(reader)?,
        extern_rlibs: StrListView::decode(reader)?,
        repack_svh: reader.read_bool()?,
        check_only: reader.read_bool()?,
    })
}

fn encode_inspect_overlay(
    req: &InspectOverlayRequest<'_>,
    writer: &mut WireWriter<'_>,
) -> Result<(), CrabinaryError> {
    writer.write_u64(req.session_id);
    writer.write_u64(req.request_id);
    writer.write_u64(req.document_generation);
    req.base.0.encode(writer);
    req.overlay_hash.encode(writer);
    writer.write_str(req.document_path)?;
    writer.write_i32(req.document_version);
    writer.write_str(req.document_text)?;
    writer.write_str(req.workspace_root)?;
    writer.write_bool(req.trusted);
    req.rustc_args.encode_into(writer)?;
    req.query.encode(writer)
}

fn decode_inspect_overlay<'a>(
    reader: &mut WireReader<'a>,
) -> Result<InspectOverlayRequest<'a>, CrabinaryError> {
    Ok(InspectOverlayRequest {
        session_id: reader.read_u64()?,
        request_id: reader.read_u64()?,
        document_generation: reader.read_u64()?,
        base: SavedDisk(SnapshotHash::decode(reader)?),
        overlay_hash: SnapshotHash::decode(reader)?,
        document_path: reader.read_str()?,
        document_version: reader.read_i32()?,
        document_text: reader.read_str()?,
        workspace_root: reader.read_str()?,
        trusted: reader.read_bool()?,
        rustc_args: StrListView::decode(reader)?,
        query: OverlayQuery::decode(reader)?,
    })
}

/// Classification of one file emitted by a compilation unit.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
#[repr(u8)]
pub enum ArtifactKind {
    /// Serialized crate metadata (`.rmeta`).
    Rmeta = 0,
    /// Rust library archive (`.rlib`).
    Rlib = 1,
    /// Native object file (`.o`).
    Object = 2,
    /// Split DWARF companion file (`.dwo`).
    Dwo = 3,
    /// Linked native executable.
    Executable = 4,
    /// Dependency info sidecar (`.d`).
    DepInfo = 5,
    /// Any other emitted file.
    Other = 6,
}

impl ArtifactKind {
    fn from_tag(tag: u8) -> Result<Self, CrabinaryError> {
        match tag {
            0 => Ok(Self::Rmeta),
            1 => Ok(Self::Rlib),
            2 => Ok(Self::Object),
            3 => Ok(Self::Dwo),
            4 => Ok(Self::Executable),
            5 => Ok(Self::DepInfo),
            6 => Ok(Self::Other),
            _ => Err(CrabinaryError::WireInvalidTag {
                kind: "ArtifactKind",
                tag,
            }),
        }
    }
}

/// Metadata for a single file written by the compiler adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ProducedArtifact {
    /// File role inside the bundle.
    pub kind: ArtifactKind,
    /// Path relative to the unit output directory or absolute path on disk.
    pub path: String,
    /// BLAKE3 digest of the emitted file bytes.
    pub digest: SnapshotHash,
    /// Logical byte length of the emitted file.
    pub byte_len: u64,
    /// Whether absence of this file invalidates the generation (`I10`, `I11`).
    pub mandatory: bool,
}

/// Structured diagnostic returned by an overlay inspection request.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct AdapterDiagnostic {
    /// Optional compiler error or lint code (for example `E0382`).
    pub code: Option<String>,
    /// LSP-compatible severity (`1` error, `2` warning, `3` info, `4` hint).
    pub severity: u8,
    /// Diagnostic text.
    pub message: String,
    /// Source file path.
    pub file: String,
    /// Inclusive UTF-8 start byte offset.
    pub byte_start: u32,
    /// Exclusive UTF-8 end byte offset.
    pub byte_end: u32,
}

/// Payload for [`AdapterResponse::Compiled`], boxed to keep small replies compact.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CompiledResponse {
    /// Compiled unit identity.
    pub unit_id: UnitId,
    /// Whether all requested checks and outputs succeeded.
    pub success: bool,
    /// Compiler exit status code.
    pub exit_code: i32,
    /// Captured compiler stderr output.
    pub stderr: String,
    /// Emitted artifacts and mandatory companions.
    pub artifacts: Vec<ProducedArtifact>,
    /// Ordered read log captured for `I04`/`I05` validation.
    pub read_log: SealedReadLog,
    /// Semantic `I09` summary.
    pub i09: I09Summary,
    /// Object-level `I10` summary.
    pub i10: I10Summary,
    /// Code generation path actually executed.
    pub codegen_path: CodegenPath,
}

/// Binary IPC response sent from `crabinary-rustc-1-100` back to `crabinary`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum AdapterResponse {
    /// Reply matching [`AdapterRequest::Ping`] or acknowledging [`AdapterRequest::Shutdown`].
    Pong {
        /// Echoed request token.
        nonce: u64,
    },
    /// Outcome of compiling or checking one saved-disk build unit.
    Compiled(Box<CompiledResponse>),
    /// Outcome of inspecting an unsaved editor overlay.
    OverlayResult {
        /// Echoed request identifier.
        request_id: u64,
        /// Document generation inspected.
        document_generation: u64,
        /// `false` when syntax errors, limits, or missing trust left analysis incomplete.
        complete: bool,
        /// Diagnostics attached to the inspected generation.
        diagnostics: Vec<AdapterDiagnostic>,
        /// Query-specific binary payload encoded with [`WireWriter`].
        payload: Vec<u8>,
    },
    /// Resolved Cargo 1.100.1 directory layout returned by the version adapter.
    CargoLayout {
        /// Effective `CARGO_HOME` directory.
        cargo_home: String,
        /// Unpacked registry sources directory.
        registry_src: String,
        /// Compressed `.crate` cache directory.
        registry_cache: String,
        /// Optional vendored sources directory.
        vendor_dir: Option<String>,
        /// Target output directory.
        target_dir: String,
        /// Ordered `.cargo/config.toml` files discovered.
        config_files: Vec<String>,
    },
    /// Explicit failure reply from the adapter.
    Error {
        /// Adapter-defined numeric error code.
        code: u16,
        /// Failure message.
        message: String,
    },
}

impl AdapterResponse {
    /// Encodes the response into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if a string, list, or payload exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        match self {
            Self::Pong { nonce } => {
                writer.write_u8(0);
                writer.write_u64(*nonce);
            }
            Self::Compiled(compiled) => {
                writer.write_u8(1);
                compiled.unit_id.0.encode(writer);
                writer.write_bool(compiled.success);
                writer.write_i32(compiled.exit_code);
                writer.write_str(&compiled.stderr)?;
                encode_artifacts(&compiled.artifacts, writer)?;
                compiled.read_log.encode(writer)?;
                compiled.i09.encode(writer);
                compiled.i10.encode(writer);
                compiled.codegen_path.encode(writer);
            }
            Self::OverlayResult {
                request_id,
                document_generation,
                complete,
                diagnostics,
                payload,
            } => {
                writer.write_u8(2);
                writer.write_u64(*request_id);
                writer.write_u64(*document_generation);
                writer.write_bool(*complete);
                encode_diagnostics(diagnostics, writer)?;
                writer.write_bytes(payload)?;
            }
            Self::CargoLayout {
                cargo_home,
                registry_src,
                registry_cache,
                vendor_dir,
                target_dir,
                config_files,
            } => {
                writer.write_u8(3);
                writer.write_str(cargo_home)?;
                writer.write_str(registry_src)?;
                writer.write_str(registry_cache)?;
                writer.write_opt_str(vendor_dir.as_deref())?;
                writer.write_str(target_dir)?;
                writer.write_count(config_files.len())?;
                for file in config_files {
                    writer.write_str(file)?;
                }
            }
            Self::Error { code, message } => {
                writer.write_u8(4);
                writer.write_u16(*code);
                writer.write_str(message)?;
            }
        }
        Ok(())
    }

    /// Decodes an [`AdapterResponse`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid UTF-8, or unknown tags.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        match reader.read_u8()? {
            0 => Ok(Self::Pong {
                nonce: reader.read_u64()?,
            }),
            1 => Ok(Self::Compiled(Box::new(CompiledResponse {
                unit_id: UnitId(SnapshotHash::decode(reader)?),
                success: reader.read_bool()?,
                exit_code: reader.read_i32()?,
                stderr: reader.read_str()?.to_owned(),
                artifacts: decode_artifacts(reader)?,
                read_log: SealedReadLog::decode(reader)?,
                i09: I09Summary::decode(reader)?,
                i10: I10Summary::decode(reader)?,
                codegen_path: CodegenPath::decode(reader)?,
            }))),
            2 => Ok(Self::OverlayResult {
                request_id: reader.read_u64()?,
                document_generation: reader.read_u64()?,
                complete: reader.read_bool()?,
                diagnostics: decode_diagnostics(reader)?,
                payload: reader.read_bytes()?.to_vec(),
            }),
            3 => decode_cargo_layout(reader),
            4 => Ok(Self::Error {
                code: reader.read_u16()?,
                message: reader.read_str()?.to_owned(),
            }),
            tag => Err(CrabinaryError::WireInvalidTag {
                kind: "AdapterResponse",
                tag,
            }),
        }
    }
}

fn encode_artifacts(
    artifacts: &[ProducedArtifact],
    writer: &mut WireWriter<'_>,
) -> Result<(), CrabinaryError> {
    writer.write_count(artifacts.len())?;
    for item in artifacts {
        writer.write_u8(item.kind as u8);
        writer.write_str(&item.path)?;
        item.digest.encode(writer);
        writer.write_u64(item.byte_len);
        writer.write_bool(item.mandatory);
    }
    Ok(())
}

fn decode_artifacts(reader: &mut WireReader<'_>) -> Result<Vec<ProducedArtifact>, CrabinaryError> {
    let count = reader.read_count()?;
    let mut items = Vec::with_capacity(count.min(reader.remaining_len() / 46));
    for _ in 0..count {
        items.push(ProducedArtifact {
            kind: ArtifactKind::from_tag(reader.read_u8()?)?,
            path: reader.read_str()?.to_owned(),
            digest: SnapshotHash::decode(reader)?,
            byte_len: reader.read_u64()?,
            mandatory: reader.read_bool()?,
        });
    }
    Ok(items)
}

fn encode_diagnostics(
    diagnostics: &[AdapterDiagnostic],
    writer: &mut WireWriter<'_>,
) -> Result<(), CrabinaryError> {
    writer.write_count(diagnostics.len())?;
    for diag in diagnostics {
        writer.write_opt_str(diag.code.as_deref())?;
        writer.write_u8(diag.severity);
        writer.write_str(&diag.message)?;
        writer.write_str(&diag.file)?;
        writer.write_u32(diag.byte_start);
        writer.write_u32(diag.byte_end);
    }
    Ok(())
}

fn decode_diagnostics(
    reader: &mut WireReader<'_>,
) -> Result<Vec<AdapterDiagnostic>, CrabinaryError> {
    let count = reader.read_count()?;
    let mut items = Vec::with_capacity(count.min(reader.remaining_len() / 18));
    for _ in 0..count {
        items.push(AdapterDiagnostic {
            code: reader.read_opt_str()?.map(str::to_owned),
            severity: reader.read_u8()?,
            message: reader.read_str()?.to_owned(),
            file: reader.read_str()?.to_owned(),
            byte_start: reader.read_u32()?,
            byte_end: reader.read_u32()?,
        });
    }
    Ok(items)
}

fn decode_cargo_layout(reader: &mut WireReader<'_>) -> Result<AdapterResponse, CrabinaryError> {
    let cargo_home = reader.read_str()?.to_owned();
    let registry_src = reader.read_str()?.to_owned();
    let registry_cache = reader.read_str()?.to_owned();
    let vendor_dir = reader.read_opt_str()?.map(str::to_owned);
    let target_dir = reader.read_str()?.to_owned();
    let count = reader.read_count()?;
    let mut config_files = Vec::with_capacity(count.min(reader.remaining_len() / 4));
    for _ in 0..count {
        config_files.push(reader.read_str()?.to_owned());
    }
    Ok(AdapterResponse::CargoLayout {
        cargo_home,
        registry_src,
        registry_cache,
        vendor_dir,
        target_dir,
        config_files,
    })
}

/// Locates the `crabinary` CLI executable via `CRABINARY_BIN`, sibling directories, or `PATH`.
///
/// # Errors
///
/// Returns [`CrabinaryError::BinaryNotFound`] if no matching executable file exists.
pub fn locate_crabinary_bin() -> Result<PathBuf, CrabinaryError> {
    locate_binary("crabinary", "CRABINARY_BIN")
}

/// Locates the `crabinary-rustc-1-100` adapter via `CRABINARY_ADAPTER_BIN`, sibling directories, or `PATH`.
///
/// # Errors
///
/// Returns [`CrabinaryError::BinaryNotFound`] if no matching executable file exists.
pub fn locate_adapter_bin() -> Result<PathBuf, CrabinaryError> {
    locate_binary("crabinary-rustc-1-100", "CRABINARY_ADAPTER_BIN")
}

fn locate_binary(name: &'static str, env_key: &str) -> Result<PathBuf, CrabinaryError> {
    let mut searched = Vec::new();
    if let Some(override_path) = env::var_os(env_key).filter(|value| !value.is_empty()) {
        let candidate = PathBuf::from(override_path);
        if candidate.is_file() {
            return Ok(candidate);
        }
        searched.push(format!("{env_key}={}", candidate.display()));
        return Err(CrabinaryError::BinaryNotFound {
            name,
            searched: searched.join(", "),
        });
    }

    let file_name = format!("{name}{}", env::consts::EXE_SUFFIX);
    if let Ok(exe) = env::current_exe() {
        if exe.file_name().is_some_and(|n| n == file_name.as_str()) && exe.is_file() {
            return Ok(exe);
        }
        if let Some(dir) = exe.parent() {
            let sibling = dir.join(&file_name);
            if sibling.is_file() {
                return Ok(sibling);
            }
            searched.push(sibling.display().to_string());
            if dir.file_name().is_some_and(|n| n == "deps")
                && let Some(parent) = dir.parent()
            {
                let up = parent.join(&file_name);
                if up.is_file() {
                    return Ok(up);
                }
                searched.push(up.display().to_string());
            }
        }
    }

    if let Some(path_var) = env::var_os("PATH") {
        for dir in env::split_paths(&path_var) {
            let candidate = dir.join(&file_name);
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
        searched.push("PATH".to_owned());
    }

    Err(CrabinaryError::BinaryNotFound {
        name,
        searched: searched.join(", "),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Property: hashing matches the published BLAKE3 empty vector and hex parsing rejects invalid widths/digits.
    /// Seam: [`SnapshotHash::hash_bytes`] and [`SnapshotHash::from_hex`].
    /// Oracle: official BLAKE3 test vector `af1349b9...3262` for `b""`.
    /// Fault: silent cache key mismatch against external BLAKE3 tools or acceptance of truncated keys.
    /// Probe: changing nibble shift in `from_hex` breaks the test-vector round trip.
    #[test]
    fn snapshot_hash_hex_round_trip_and_rejection() {
        let empty = SnapshotHash::hash_bytes(b"");
        let vector = "af1349b9f5f9a1a6a0404dea36dcc9499bcb25c9adc112b7cc9a93cae41f3262";
        assert_eq!(empty.to_string(), vector);
        assert_eq!(SnapshotHash::from_hex(vector).unwrap(), empty);
        assert_eq!(
            SnapshotHash::from_hex(&vector.to_ascii_uppercase()).unwrap(),
            empty
        );
        assert!(SnapshotHash::from_hex("abcd").is_err());
        assert!(SnapshotHash::from_hex(&"z".repeat(64)).is_err());
    }

    /// Property: `PassMask` accepts strictly `0..32`, `TrustGrant` strips upper bits, and trust defaults closed.
    /// Seam: [`PassMask::from_bits`], [`WorkspaceTrust::default`], and [`TrustGrant::with_capabilities`].
    /// Oracle: `SPEC.md` Sections 5.2 (5 passes) and 7.1 (untrusted by default).
    /// Fault: unknown pass bits leaking into cache keys or untrusted workspaces executing project code.
    /// Probe: masking `bits` instead of rejecting in `PassMask::from_bits` fails for `bits >= 32`.
    #[test]
    fn pass_mask_rejects_unknown_bits_and_trust_defaults_untrusted() {
        for bits in 0..=u8::MAX {
            assert_eq!(PassMask::from_bits(bits).is_some(), bits < 32);
            let grant = TrustGrant::with_capabilities(PathBuf::from("/ws"), bits);
            assert_eq!(grant.capabilities(), bits & 0b0000_0111);
        }
        assert!(!WorkspaceTrust::default().is_trusted());
    }

    /// Property: read-log validation evaluates strictly in order, borrows keys, and halts on first mismatch or `None`.
    /// Seam: [`SealedReadLog::from_entries`], [`SealedReadLog::first_changed`], and [`SealedReadLog::as_bytes`].
    /// Oracle: `SPEC.md` `I05` ordered validation with stop-on-first-difference.
    /// Fault: consulting a deleted item on an obsolete dependency branch after an earlier condition changed.
    /// Probe: continuing past a mismatch in `first_changed` appends `src/obsolete.rs` to `visited`.
    #[test]
    fn sealed_read_log_stops_at_first_changed_entry_without_reading_tail() {
        let h1 = SnapshotHash::hash_bytes(b"v1");
        let h2 = SnapshotHash::hash_bytes(b"v2");
        let log = SealedReadLog::from_entries(&[
            DepReadEntry {
                kind: DepReadKind::SourceFile,
                key: "src/a.rs",
                value_hash: Some(h1),
            },
            DepReadEntry {
                kind: DepReadKind::NegativeNameLookup,
                key: "crate::Missing",
                value_hash: None,
            },
            DepReadEntry {
                kind: DepReadKind::SourceFile,
                key: "src/obsolete.rs",
                value_hash: Some(h2),
            },
        ])
        .unwrap();

        let range = log.as_bytes().as_ptr_range();
        let mut visited = Vec::new();
        let mismatch = log.first_changed(|entry| {
            assert!(range.contains(&entry.key.as_ptr()));
            visited.push(entry.key.to_owned());
            match entry.key {
                "src/a.rs" => Some(Some(h1)),
                "crate::Missing" => Some(Some(h2)),
                _ => Some(entry.value_hash),
            }
        });
        assert_eq!(visited, vec!["src/a.rs", "crate::Missing"]);
        assert_eq!(
            mismatch.map(|(idx, e)| (idx, e.key)),
            Some((1, "crate::Missing"))
        );

        let mut visited_unknown = 0_usize;
        let unknown = log.first_changed(|_| {
            visited_unknown += 1;
            None
        });
        assert_eq!(visited_unknown, 1);
        assert_eq!(unknown.map(|(idx, _)| idx), Some(0));
    }

    /// Property: IPC frames round-trip with zero-copy request strings and reject tampered tags or pass masks.
    /// Seam: [`AdapterRequest::encode`], [`AdapterRequest::decode`], [`AdapterResponse::encode`], [`AdapterResponse::decode`].
    /// Oracle: exact structural equality, `as_ptr_range` borrowing, and `WireInvalidTag` rejection on bad tags.
    /// Fault: corrupted cross-process compile requests or hidden heap allocations when decoding strings.
    /// Probe: removing tag validation in `AdapterRequest::decode` accepts `[0xff]`.
    #[test]
    fn adapter_request_and_response_round_trip() {
        let mut args_buf = Vec::new();
        {
            let mut writer = WireWriter::new(&mut args_buf);
            writer.write_str("--edition=2024").unwrap();
            writer.write_str("-Cdebuginfo=2").unwrap();
        }
        let args = StrListView::from_raw(2, &args_buf).unwrap();
        let req = AdapterRequest::CompileUnit(CompileUnitRequest {
            unit_id: UnitId(SnapshotHash::hash_bytes(b"u")),
            config_id: ConfigId(SnapshotHash::hash_bytes(b"c")),
            snapshot: SavedDisk(SnapshotHash::hash_bytes(b"s")),
            codegen_path: CodegenPath::DevPolicy {
                version: DevPolicyVersion::V1,
                passes: PassMask::ALL.without(PassMask::PASS_D),
            },
            crate_name: "demo",
            crate_root: "src/lib.rs",
            out_dir: "target/out",
            emit_kind: "metadata,link",
            sysroot: Some("/sys"),
            rustc_args: args,
            env_pairs: StrListView::EMPTY,
            extern_rlibs: StrListView::EMPTY,
            repack_svh: true,
            check_only: false,
        });
        let mut wire = Vec::new();
        req.encode(&mut WireWriter::new(&mut wire)).unwrap();
        let mut reader = WireReader::new(&wire);
        let decoded = AdapterRequest::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        assert_eq!(decoded, req);
        if let AdapterRequest::CompileUnit(inner) = decoded {
            assert!(wire.as_ptr_range().contains(&inner.crate_name.as_ptr()));
        }

        let mut bad_tag = WireReader::new(&[0xff]);
        assert!(matches!(
            AdapterRequest::decode(&mut bad_tag),
            Err(CrabinaryError::WireInvalidTag {
                kind: "AdapterRequest",
                tag: 0xff
            })
        ));
        let mut bad_mask = wire.clone();
        bad_mask[1 + 96 + 1 + 4] = 0xff;
        assert!(matches!(
            AdapterRequest::decode(&mut WireReader::new(&bad_mask)),
            Err(CrabinaryError::WireInvalidTag {
                kind: "PassMask",
                tag: 0xff
            })
        ));

        let resp = AdapterResponse::Compiled(Box::new(CompiledResponse {
            unit_id: UnitId(SnapshotHash::hash_bytes(b"u")),
            success: true,
            exit_code: 0,
            stderr: String::new(),
            artifacts: vec![ProducedArtifact {
                kind: ArtifactKind::Rmeta,
                path: "libdemo.rmeta".to_owned(),
                digest: SnapshotHash::hash_bytes(b"meta"),
                byte_len: 128,
                mandatory: true,
            }],
            read_log: SealedReadLog::empty(),
            i09: I09Summary::default(),
            i10: I10Summary::default(),
            codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
        }));
        let mut resp_wire = Vec::new();
        resp.encode(&mut WireWriter::new(&mut resp_wire)).unwrap();
        let mut resp_reader = WireReader::new(&resp_wire);
        let decoded_resp = AdapterResponse::decode(&mut resp_reader).unwrap();
        resp_reader.finish().unwrap();
        assert_eq!(decoded_resp, resp);
    }

    /// Property: explanation records flag missing causes as `unknown` and `I09`/`I10` digests reflect every field.
    /// Seam: [`WorkExplanationRecord`], [`I09Summary::combined_hash`], and [`I10Summary::combined_hash`].
    /// Oracle: `SPEC.md` Section 8 (unknown cause disclosure) and Section 3.2 (`I09` auto traits, `I10` companions).
    /// Fault: misattributing a rebuild or reusing a dependent object after an `Arc` to `Rc` private field change.
    /// Probe: omitting `auto_traits_hash` in `I09Summary::combined_hash` collapses the two digests.
    #[test]
    fn explanation_record_round_trip_and_unknown_cause() {
        let mut record = WorkExplanationRecord {
            request_id: 7,
            unit_id: UnitId(SnapshotHash::ZERO),
            stage: "semantic".to_owned(),
            first_changed_input: None,
            change_path: vec!["src/lib.rs".to_owned()],
            decision: ReuseDecision::RecomputedFallback,
            fallback: Some(FallbackReason::UnclassifiedFlag),
            cpu_time: Duration::from_millis(12),
            elapsed_time: Duration::from_millis(19),
            additional_bytes: 4096,
        };
        assert!(record.first_cause_summary().contains("cause=unknown"));
        let mut buf = Vec::new();
        record.encode(&mut WireWriter::new(&mut buf)).unwrap();
        let mut reader = WireReader::new(&buf);
        let decoded = WorkExplanationRecord::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        assert_eq!(decoded, record);

        record.first_changed_input = Some("src/lib.rs".to_owned());
        assert!(!record.first_cause_summary().contains("cause=unknown"));
        assert!(record.first_cause_summary().contains("src/lib.rs"));

        let base_i09 = I09Summary::default();
        let mut changed_i09 = base_i09;
        changed_i09.auto_traits_hash = SnapshotHash::hash_bytes(b"rc");
        assert_ne!(base_i09.combined_hash(), changed_i09.combined_hash());

        let base_i10 = I10Summary::default();
        let mut changed_i10 = base_i10;
        changed_i10.companions_hash = SnapshotHash::hash_bytes(b"dwo");
        assert_ne!(base_i10.combined_hash(), changed_i10.combined_hash());
    }

    /// Property: decoding any duration with `nanos >= 1_000_000_000` (including `u64::MAX` seconds) returns an error without panicking.
    /// Seam: [`WorkExplanationRecord::encode`] and [`WorkExplanationRecord::decode`].
    /// Oracle: canonical `Duration` invariant `0 <= subsec_nanos < 1_000_000_000`.
    /// Fault: process abort (`overflow in Duration::new`) on a crafted wire frame.
    /// Probe: removing the `nanos >= 1_000_000_000` guard panics with exit 101 on `(u64::MAX, 1_000_000_000)`.
    #[test]
    fn work_explanation_decode_rejects_non_canonical_and_overflow_duration() {
        let record = WorkExplanationRecord {
            request_id: 1,
            unit_id: UnitId(SnapshotHash::ZERO),
            stage: "link".to_owned(),
            first_changed_input: None,
            change_path: Vec::new(),
            decision: ReuseDecision::CacheHit,
            fallback: None,
            cpu_time: Duration::ZERO,
            elapsed_time: Duration::ZERO,
            additional_bytes: 0,
        };
        let mut buf = Vec::new();
        record.encode(&mut WireWriter::new(&mut buf)).unwrap();
        let cpu_secs_off = buf.len() - 32;
        let cpu_nanos_off = buf.len() - 24;
        for (secs, nanos) in [
            (0_u64, 1_000_000_000_u32),
            (u64::MAX, 1_000_000_000_u32),
            (u64::MAX, u32::MAX),
        ] {
            let mut bad = buf.clone();
            bad[cpu_secs_off..cpu_secs_off + 8].copy_from_slice(&secs.to_le_bytes());
            bad[cpu_nanos_off..cpu_nanos_off + 4].copy_from_slice(&nanos.to_le_bytes());
            assert!(matches!(
                WorkExplanationRecord::decode(&mut WireReader::new(&bad)),
                Err(CrabinaryError::WireLengthExceeded {
                    limit: 999_999_999,
                    ..
                })
            ));
        }
    }
}
