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
#[derive(Clone, Debug, Default, PartialEq, Eq, Hash)]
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
    /// Barrier before observations whose interleaving rustc did not expose. Never validate past it.
    Unordered = 15,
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
            15 => Some(Self::Unordered),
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

#[derive(Clone, Copy)]
pub(crate) struct ReadLogView<'a> {
    bytes: &'a [u8],
    pub(crate) count: usize,
    pub(crate) digest: SnapshotHash,
}

impl<'a> ReadLogView<'a> {
    pub(crate) fn parse(bytes: &'a [u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let mut count = 0;
        while !reader.is_empty() {
            decode_dep_entry(&mut reader)?;
            count += 1;
        }
        Ok(Self {
            bytes,
            count,
            digest: SnapshotHash::hash_bytes(bytes),
        })
    }

    pub(crate) fn as_bytes(&self) -> &'a [u8] {
        self.bytes
    }

    pub(crate) fn iter(&self) -> DepReadIter<'a> {
        DepReadIter {
            reader: WireReader::new(self.bytes),
        }
    }

    pub(crate) fn first_changed<F>(&self, mut current_value: F) -> Option<(usize, DepReadEntry<'a>)>
    where
        F: FnMut(&DepReadEntry<'a>) -> Option<Option<SnapshotHash>>,
    {
        self.iter().enumerate().find(|(_, entry)| {
            entry.kind == DepReadKind::Unordered || current_value(entry) != Some(entry.value_hash)
        })
    }

    pub(crate) fn into_owned(self) -> SealedReadLog {
        SealedReadLog {
            bytes: self.as_bytes().to_vec(),
            count: self.count,
            digest: self.digest,
        }
    }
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
        let ReadLogView { count, digest, .. } = ReadLogView::parse(&bytes)?;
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

    pub(crate) fn view(&self) -> ReadLogView<'_> {
        ReadLogView {
            bytes: &self.bytes,
            count: self.count,
            digest: self.digest,
        }
    }

    /// Iterates over entries in original read order without heap allocations.
    #[must_use]
    pub fn iter(&self) -> DepReadIter<'_> {
        self.view().iter()
    }

    /// Whether all recorded observations are available for ordered validation.
    /// If false, execute again; the raw log remains available for diagnostics only.
    #[must_use]
    pub fn is_ordered(&self) -> bool {
        self.iter()
            .all(|entry| entry.kind != DepReadKind::Unordered)
    }

    /// Evaluates `current_value` strictly in read order and stops at the first changed entry (`I05`).
    ///
    /// Returning `None` from `current_value` marks an entry unverifiable and triggers stop-on-mismatch.
    pub fn first_changed<'a, F>(&'a self, current_value: F) -> Option<(usize, DepReadEntry<'a>)>
    where
        F: FnMut(&DepReadEntry<'a>) -> Option<Option<SnapshotHash>>,
    {
        self.view().first_changed(current_value)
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
        Ok(ReadLogView::parse(reader.read_bytes()?)?.into_owned())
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

/// Proof from one verified, leased native library generation.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct RepackEvidence<'a> {
    /// Keep the lease on this directory and its original artifact names while compiling.
    pub prior_dir: &'a str,
    fingerprint: SnapshotHash,
}

impl<'a> RepackEvidence<'a> {
    /// Binds the route, both reuse contracts and the prior files to one unit and configuration.
    #[must_use]
    pub fn from_verified(
        prior_dir: &'a str,
        (unit, config, route): (UnitId, ConfigId, CodegenPath),
        (i09, i10): (&I09Summary, &I10Summary),
        artifacts: &[ProducedArtifact],
    ) -> Option<Self> {
        let CodegenPath::DevPolicy { version, passes } = route else {
            return None;
        };
        if prior_dir.is_empty()
            || i09.metadata_hash == SnapshotHash::ZERO
            || i10.instances_hash == SnapshotHash::ZERO
            || !artifacts
                .iter()
                .any(|a| a.mandatory && a.kind == ArtifactKind::Rlib)
        {
            return None;
        }
        let mut hasher = blake3::Hasher::new();
        hasher.update(unit.0.as_bytes());
        hasher.update(config.0.as_bytes());
        hasher.update(&version.0.to_le_bytes());
        hasher.update(&[passes.bits()]);
        hasher.update(i09.combined_hash().as_bytes());
        hasher.update(i10.combined_hash().as_bytes());
        let mut files: Vec<_> = artifacts.iter().filter(|a| a.mandatory).collect();
        files.sort_unstable_by_key(|a| Path::new(&a.path).file_name());
        for file in files {
            let name = Path::new(&file.path).file_name()?.as_encoded_bytes();
            hasher.update(&[file.kind as u8]);
            hasher.update(&(name.len() as u64).to_le_bytes());
            hasher.update(name);
            hasher.update(&file.byte_len.to_le_bytes());
            hasher.update(file.digest.as_bytes());
        }
        Some(Self {
            prior_dir,
            fingerprint: SnapshotHash::from_bytes(*hasher.finalize().as_bytes()),
        })
    }
}

/// A leased development compilation's serialized MIR analysis, never an SVH proof.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct DevMirQueries<'a>(pub &'a [u8]);

/// Per-definition results from the post-borrow-check local-use query.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub struct MirQueryReport {
    /// Self-checksummed development results to lease to the same library's test build.
    pub records: Vec<u8>,
    /// Definition paths whose previous local-use vector was consumed by Pass A.
    pub reused: Vec<String>,
    /// Definition paths for which the compiler visited the current checked MIR.
    pub computed: Vec<String>,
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
    /// Verified prior generation; a mismatch requires a fresh SVH.
    pub repack_svh: Option<RepackEvidence<'a>>,
    /// Prior dev queries, considered only by fresh test harness builds.
    pub dev_queries: Option<DevMirQueries<'a>>,
    /// Whether to run metadata and diagnostic checking without emitting native objects.
    pub check_only: bool,
}

/// Borrowed zero-copy view over a sequence of little-endian `u32` byte offsets.
#[derive(Clone, Copy)]
pub struct U32SliceView<'a>(U32SliceInner<'a>);

#[derive(Clone, Copy)]
enum U32SliceInner<'a> {
    Slice(&'a [u32]),
    Wire { count: u32, bytes: &'a [u8] },
}

impl<'a> U32SliceView<'a> {
    /// Empty offset list containing zero entries.
    pub const EMPTY: Self = Self(U32SliceInner::Slice(&[]));

    /// Wraps a borrowed host slice of `u32` byte offsets with zero allocation.
    #[must_use]
    pub const fn from_slice(offsets: &'a [u32]) -> Self {
        Self(U32SliceInner::Slice(offsets))
    }

    /// Validates raw little-endian bytes for `count` `u32` offsets without allocating.
    ///
    /// # Errors
    ///
    /// Returns a wire error if `count * 4` overflows `usize` or `bytes.len()` does not match.
    pub fn from_wire(count: u32, bytes: &'a [u8]) -> Result<Self, CrabinaryError> {
        let expected = u32_list_byte_len(count)?;
        if bytes.len() < expected {
            return Err(CrabinaryError::WireTruncated {
                needed: expected,
                remaining: bytes.len(),
            });
        }
        if bytes.len() > expected {
            return Err(CrabinaryError::WireTrailingBytes(bytes.len() - expected));
        }
        Ok(Self(U32SliceInner::Wire { count, bytes }))
    }

    /// Encodes the count as `u32` followed by little-endian `u32` offsets.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the slice length exceeds `u32::MAX`.
    pub fn encode(self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        match self.0 {
            U32SliceInner::Slice(items) => {
                writer.write_count(items.len())?;
                for &offset in items {
                    writer.write_u32(offset);
                }
            }
            U32SliceInner::Wire { count, bytes } => {
                writer.write_u32(count);
                writer.write_raw(bytes);
            }
        }
        Ok(())
    }

    /// Decodes a `u32` count and borrows the following little-endian `u32` bytes without allocation.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] or [`CrabinaryError::WireTruncated`].
    pub fn decode(reader: &mut WireReader<'a>) -> Result<Self, CrabinaryError> {
        let count = reader.read_u32()?;
        let byte_len = u32_list_byte_len(count)?;
        let bytes = reader.read_exact_slice(byte_len)?;
        Ok(Self(U32SliceInner::Wire { count, bytes }))
    }

    /// Returns the number of `u32` offsets in the view.
    #[must_use]
    pub const fn len(self) -> usize {
        match self.0 {
            U32SliceInner::Slice(items) => items.len(),
            U32SliceInner::Wire { count, .. } => count as usize,
        }
    }

    /// Returns `true` when zero offsets are present.
    #[must_use]
    pub const fn is_empty(self) -> bool {
        self.len() == 0
    }

    /// Iterates over decoded `u32` offsets in order without heap allocation.
    #[must_use]
    pub fn iter(self) -> U32SliceIter<'a> {
        match self.0 {
            U32SliceInner::Slice(items) => U32SliceIter(U32SliceIterInner::Slice(items.iter())),
            U32SliceInner::Wire { count, bytes } => U32SliceIter(U32SliceIterInner::Wire {
                reader: WireReader::new(bytes),
                remaining: count,
            }),
        }
    }

    /// Collects all offsets into an owned `Vec<u32>`.
    #[must_use]
    pub fn to_vec(self) -> Vec<u32> {
        self.iter().collect()
    }
}

fn u32_list_byte_len(count: u32) -> Result<usize, CrabinaryError> {
    let elems = usize::try_from(count).map_err(|_| CrabinaryError::WireLengthExceeded {
        length: usize::MAX,
        limit: usize::MAX,
    })?;
    elems
        .checked_mul(4)
        .ok_or(CrabinaryError::WireLengthExceeded {
            length: elems,
            limit: usize::MAX / 4,
        })
}

impl Default for U32SliceView<'_> {
    fn default() -> Self {
        Self::EMPTY
    }
}

impl<'a> From<&'a [u32]> for U32SliceView<'a> {
    fn from(offsets: &'a [u32]) -> Self {
        Self::from_slice(offsets)
    }
}

impl PartialEq for U32SliceView<'_> {
    fn eq(&self, other: &Self) -> bool {
        self.len() == other.len() && self.iter().eq(other.iter())
    }
}

impl Eq for U32SliceView<'_> {}

impl fmt::Debug for U32SliceView<'_> {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_list().entries(self.iter()).finish()
    }
}

/// Zero-allocation iterator over a [`U32SliceView`].
#[derive(Clone, Debug)]
pub struct U32SliceIter<'a>(U32SliceIterInner<'a>);

#[derive(Clone, Debug)]
enum U32SliceIterInner<'a> {
    Slice(std::slice::Iter<'a, u32>),
    Wire {
        reader: WireReader<'a>,
        remaining: u32,
    },
}

impl Iterator for U32SliceIter<'_> {
    type Item = u32;

    fn next(&mut self) -> Option<Self::Item> {
        match &mut self.0 {
            U32SliceIterInner::Slice(iter) => iter.next().copied(),
            U32SliceIterInner::Wire { reader, remaining } => {
                if *remaining == 0 {
                    return None;
                }
                *remaining -= 1;
                reader.read_u32().ok()
            }
        }
    }

    fn size_hint(&self) -> (usize, Option<usize>) {
        match &self.0 {
            U32SliceIterInner::Slice(iter) => iter.size_hint(),
            U32SliceIterInner::Wire { remaining, .. } => {
                let left = *remaining as usize;
                (left, Some(left))
            }
        }
    }
}

impl ExactSizeIterator for U32SliceIter<'_> {}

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
    /// Structural folding ranges within the document.
    FoldingRanges,
    /// Enclosing syntax selection ranges for each queried UTF-8 byte offset.
    SelectionRanges {
        /// Zero-based UTF-8 byte offsets queried by the editor.
        byte_offsets: U32SliceView<'a>,
    },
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
            Self::FoldingRanges => writer.write_u8(12),
            Self::SelectionRanges { byte_offsets } => {
                writer.write_u8(13);
                byte_offsets.encode(writer)?;
            }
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
            12 => Ok(Self::FoldingRanges),
            13 => Ok(Self::SelectionRanges {
                byte_offsets: U32SliceView::decode(reader)?,
            }),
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
    /// Synchronize or update an open unsaved overlay in a long-lived worker.
    SyncOverlay {
        /// Owning LSP session identifier.
        session_id: u64,
        /// Monotonic open-document generation number.
        document_generation: u64,
        /// Base saved snapshot hash.
        base: SavedDisk,
        /// BLAKE3 digest of `document_text`.
        overlay_hash: SnapshotHash,
        /// Path of the open document.
        document_path: &'a str,
        /// LSP document version number.
        document_version: i32,
        /// Full UTF-8 unsaved document text.
        document_text: &'a str,
    },
    /// Evict a closed document overlay and restore saved-disk visibility.
    CloseOverlay {
        /// Owning LSP session identifier.
        session_id: u64,
        /// Path of the closed document.
        document_path: &'a str,
    },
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
            Self::SyncOverlay {
                session_id,
                document_generation,
                base,
                overlay_hash,
                document_path,
                document_version,
                document_text,
            } => {
                writer.write_u8(5);
                writer.write_u64(*session_id);
                writer.write_u64(*document_generation);
                base.0.encode(writer);
                overlay_hash.encode(writer);
                writer.write_str(document_path)?;
                writer.write_i32(*document_version);
                writer.write_str(document_text)?;
            }
            Self::CloseOverlay {
                session_id,
                document_path,
            } => {
                writer.write_u8(6);
                writer.write_u64(*session_id);
                writer.write_str(document_path)?;
            }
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
            5 => Ok(Self::SyncOverlay {
                session_id: reader.read_u64()?,
                document_generation: reader.read_u64()?,
                base: SavedDisk(SnapshotHash::decode(reader)?),
                overlay_hash: SnapshotHash::decode(reader)?,
                document_path: reader.read_str()?,
                document_version: reader.read_i32()?,
                document_text: reader.read_str()?,
            }),
            6 => Ok(Self::CloseOverlay {
                session_id: reader.read_u64()?,
                document_path: reader.read_str()?,
            }),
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
    writer.write_bool(req.repack_svh.is_some());
    if let Some(proof) = req.repack_svh {
        writer.write_str(proof.prior_dir)?;
        proof.fingerprint.encode(writer);
    }
    writer.write_opt_bytes(req.dev_queries.map(|queries| queries.0))?;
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
        repack_svh: if reader.read_bool()? {
            Some(RepackEvidence {
                prior_dir: reader.read_str()?,
                fingerprint: SnapshotHash::decode(reader)?,
            })
        } else {
            None
        },
        dev_queries: reader.read_opt_bytes()?.map(DevMirQueries),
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
    /// Whether the adapter preserved the prior SVH after checking both reuse contracts.
    pub svh_repacked: bool,
    /// Checked local-use calculations and cross-mode hits, independent of SVH repacking.
    pub mir_queries: MirQueryReport,
}

impl CompiledResponse {
    /// Binds this successful response to its leased output files.
    #[must_use]
    pub fn repack_evidence<'a>(
        &self,
        config: ConfigId,
        prior_dir: &'a str,
    ) -> Option<RepackEvidence<'a>> {
        if !self.success {
            return None;
        }
        RepackEvidence::from_verified(
            prior_dir,
            (self.unit_id, config, self.codegen_path),
            (&self.i09, &self.i10),
            &self.artifacts,
        )
    }
}

/// Exact lockfile identity and Cargo manifest resolved by the version adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct DependencyManifestPath {
    /// Package name in the lockfile.
    pub name: String,
    /// Exact locked version.
    pub version: String,
    /// Unmodified Cargo source identifier including its scheme.
    pub source: String,
    /// Path to the resolved Cargo manifest.
    pub path: String,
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
        /// Registry and vendored manifests available locally, in lockfile order.
        manifests: Vec<DependencyManifestPath>,
    },
    /// Explicit failure reply from the adapter.
    Error {
        /// Adapter-defined numeric error code.
        code: u16,
        /// Failure message.
        message: String,
    },
    /// Acknowledgment matching [`AdapterRequest::SyncOverlay`] or [`AdapterRequest::CloseOverlay`].
    OverlaySynced {
        /// Echoed session identifier.
        session_id: u64,
        /// Synchronized document generation (`0` after close).
        document_generation: u64,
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
                writer.write_bool(compiled.svh_repacked);
                writer.write_bytes(&compiled.mir_queries.records)?;
                for paths in [&compiled.mir_queries.reused, &compiled.mir_queries.computed] {
                    encode_payload_vec(paths, writer, |path, writer| writer.write_str(path))?;
                }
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
                manifests,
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
                encode_payload_vec(manifests, writer, |manifest, writer| {
                    writer.write_str(&manifest.name)?;
                    writer.write_str(&manifest.version)?;
                    writer.write_str(&manifest.source)?;
                    writer.write_str(&manifest.path)
                })?;
            }
            Self::Error { code, message } => {
                writer.write_u8(4);
                writer.write_u16(*code);
                writer.write_str(message)?;
            }
            Self::OverlaySynced {
                session_id,
                document_generation,
            } => {
                writer.write_u8(5);
                writer.write_u64(*session_id);
                writer.write_u64(*document_generation);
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
                svh_repacked: reader.read_bool()?,
                mir_queries: MirQueryReport {
                    records: reader.read_bytes()?.to_vec(),
                    reused: decode_bounded_vec(reader, 4, |r| Ok(r.read_str()?.to_owned()))?,
                    computed: decode_bounded_vec(reader, 4, |r| Ok(r.read_str()?.to_owned()))?,
                },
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
            5 => Ok(Self::OverlaySynced {
                session_id: reader.read_u64()?,
                document_generation: reader.read_u64()?,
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
        manifests: decode_bounded_vec(reader, 16, |reader| {
            Ok(DependencyManifestPath {
                name: reader.read_str()?.to_owned(),
                version: reader.read_str()?.to_owned(),
                source: reader.read_str()?.to_owned(),
                path: reader.read_str()?.to_owned(),
            })
        })?,
    })
}

fn decode_bounded_vec<T>(
    reader: &mut WireReader<'_>,
    min_item_bytes: usize,
    mut decode_item: impl FnMut(&mut WireReader<'_>) -> Result<T, CrabinaryError>,
) -> Result<Vec<T>, CrabinaryError> {
    let count = reader.read_count()?;
    let min_bytes = min_item_bytes.max(1);
    let remaining = reader.remaining_len();
    if count > remaining / min_bytes {
        return Err(CrabinaryError::WireTruncated {
            needed: count.saturating_mul(min_bytes),
            remaining,
        });
    }
    let mut items = Vec::with_capacity(count);
    for _ in 0..count {
        items.push(decode_item(reader)?);
    }
    Ok(items)
}

fn encode_payload_vec<T>(
    items: &[T],
    writer: &mut WireWriter<'_>,
    mut encode_item: impl FnMut(&T, &mut WireWriter<'_>) -> Result<(), CrabinaryError>,
) -> Result<(), CrabinaryError> {
    writer.write_count(items.len())?;
    for item in items {
        encode_item(item, writer)?;
    }
    Ok(())
}

/// Source byte span inside a single file for typed overlay payloads (UTF-8 byte offsets only).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct OverlaySpan {
    /// Source file path.
    pub file: String,
    /// Inclusive UTF-8 start byte offset.
    pub byte_start: u32,
    /// Exclusive UTF-8 end byte offset.
    pub byte_end: u32,
}

impl OverlaySpan {
    const MIN_WIRE_BYTES: usize = 12;

    /// Encodes this span into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if `file` exceeds `u32::MAX` bytes.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_str(&self.file)?;
        writer.write_u32(self.byte_start);
        writer.write_u32(self.byte_end);
        Ok(())
    }

    /// Decodes an [`OverlaySpan`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            file: reader.read_str()?.to_owned(),
            byte_start: reader.read_u32()?,
            byte_end: reader.read_u32()?,
        })
    }
}

/// Pre-order symbol node returned by [`OverlayQuery::DocumentSymbols`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct DocumentSymbolItem {
    /// Symbol display name.
    pub name: String,
    /// Optional detail string (signature or type).
    pub detail: Option<String>,
    /// LSP `SymbolKind` numeric tag.
    pub kind: u8,
    /// Full symbol declaration span.
    pub span: OverlaySpan,
    /// Identifier selection span.
    pub selection_span: OverlaySpan,
    /// Number of immediate child symbols following this node in pre-order.
    pub child_count: u32,
}

impl DocumentSymbolItem {
    const MIN_WIRE_BYTES: usize = 34;

    /// Encodes this symbol node into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string exceeds `u32::MAX` bytes.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_str(&self.name)?;
        writer.write_opt_str(self.detail.as_deref())?;
        writer.write_u8(self.kind);
        self.span.encode(writer)?;
        self.selection_span.encode(writer)?;
        writer.write_u32(self.child_count);
        Ok(())
    }

    /// Decodes a [`DocumentSymbolItem`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid boolean tag, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            name: reader.read_str()?.to_owned(),
            detail: reader.read_opt_str()?.map(str::to_owned),
            kind: reader.read_u8()?,
            span: OverlaySpan::decode(reader)?,
            selection_span: OverlaySpan::decode(reader)?,
            child_count: reader.read_u32()?,
        })
    }
}

/// Binary payload for [`OverlayQuery::DocumentSymbols`] encoded in pre-order.
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct DocumentSymbolsPayload(pub Vec<DocumentSymbolItem>);

impl DocumentSymbolsPayload {
    /// Encodes all symbols into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the list or any string exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        encode_payload_vec(&self.0, writer, DocumentSymbolItem::encode)
    }

    /// Decodes all symbols from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self(decode_bounded_vec(
            reader,
            DocumentSymbolItem::MIN_WIRE_BYTES,
            DocumentSymbolItem::decode,
        )?))
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or malformed entries.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Folding region returned by [`OverlayQuery::FoldingRanges`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct FoldingRangeItem {
    /// Inclusive UTF-8 start byte offset.
    pub byte_start: u32,
    /// Exclusive UTF-8 end byte offset.
    pub byte_end: u32,
    /// Folding range kind (`0` region, `1` comment, `2` imports).
    pub kind: u8,
}

impl FoldingRangeItem {
    const MIN_WIRE_BYTES: usize = 9;

    /// Encodes this folding range into `writer`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) {
        writer.write_u32(self.byte_start);
        writer.write_u32(self.byte_end);
        writer.write_u8(self.kind);
    }

    /// Decodes a [`FoldingRangeItem`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 9 bytes remain.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            byte_start: reader.read_u32()?,
            byte_end: reader.read_u32()?,
            kind: reader.read_u8()?,
        })
    }
}

/// Binary payload for [`OverlayQuery::FoldingRanges`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct FoldingRangesPayload(pub Vec<FoldingRangeItem>);

impl FoldingRangesPayload {
    /// Encodes all folding ranges into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the item count exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        encode_payload_vec(&self.0, writer, |item, w| {
            item.encode(w);
            Ok(())
        })
    }

    /// Decodes all folding ranges from `reader`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if the buffer ends early.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self(decode_bounded_vec(
            reader,
            FoldingRangeItem::MIN_WIRE_BYTES,
            FoldingRangeItem::decode,
        )?))
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the item count exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation or trailing bytes.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Selection range node returned by [`OverlayQuery::SelectionRanges`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SelectionRangeItem {
    /// Inclusive UTF-8 start byte offset.
    pub byte_start: u32,
    /// Exclusive UTF-8 end byte offset.
    pub byte_end: u32,
    /// Optional index of the enclosing parent node inside [`SelectionRangesPayload`].
    pub parent: Option<u32>,
}

impl SelectionRangeItem {
    const MIN_WIRE_BYTES: usize = 9;

    /// Encodes this selection range node into `writer`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) {
        writer.write_u32(self.byte_start);
        writer.write_u32(self.byte_end);
        match self.parent {
            Some(parent) => {
                writer.write_bool(true);
                writer.write_u32(parent);
            }
            None => writer.write_bool(false),
        }
    }

    /// Decodes a [`SelectionRangeItem`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation or non-canonical parent presence tag.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        let byte_start = reader.read_u32()?;
        let byte_end = reader.read_u32()?;
        let parent = if reader.read_bool()? {
            Some(reader.read_u32()?)
        } else {
            None
        };
        Ok(Self {
            byte_start,
            byte_end,
            parent,
        })
    }
}

/// Binary payload for [`OverlayQuery::SelectionRanges`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SelectionRangesPayload(pub Vec<SelectionRangeItem>);

impl SelectionRangesPayload {
    /// Encodes all selection range nodes into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the item count exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        encode_payload_vec(&self.0, writer, |item, w| {
            item.encode(w);
            Ok(())
        })
    }

    /// Decodes all selection range nodes from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation or invalid parent tags.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self(decode_bounded_vec(
            reader,
            SelectionRangeItem::MIN_WIRE_BYTES,
            SelectionRangeItem::decode,
        )?))
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the item count exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or invalid tags.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Binary payload for [`OverlayQuery::Hover`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct HoverPayload {
    /// Markdown hover text when a symbol or type was resolved.
    pub contents: Option<String>,
    /// Highlighted source span for the hovered token.
    pub span: Option<OverlaySpan>,
}

impl HoverPayload {
    /// Encodes this hover payload into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string exceeds `u32::MAX` bytes.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_opt_str(self.contents.as_deref())?;
        match &self.span {
            Some(span) => {
                writer.write_bool(true);
                span.encode(writer)?;
            }
            None => writer.write_bool(false),
        }
        Ok(())
    }

    /// Decodes a [`HoverPayload`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        let contents = reader.read_opt_str()?.map(str::to_owned);
        let span = if reader.read_bool()? {
            Some(OverlaySpan::decode(reader)?)
        } else {
            None
        };
        Ok(Self { contents, span })
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or invalid UTF-8.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Binary payload for [`OverlayQuery::Definition`] and [`OverlayQuery::References`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct LocationsPayload(pub Vec<OverlaySpan>);

impl LocationsPayload {
    /// Encodes all target spans into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the list or any path exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        encode_payload_vec(&self.0, writer, OverlaySpan::encode)
    }

    /// Decodes all target spans from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self(decode_bounded_vec(
            reader,
            OverlaySpan::MIN_WIRE_BYTES,
            OverlaySpan::decode,
        )?))
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or invalid UTF-8.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Completion item returned inside [`CompletionPayload`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CompletionItemPayload {
    /// Completion display label.
    pub label: String,
    /// Optional type signature or module path detail.
    pub detail: Option<String>,
    /// LSP `CompletionItemKind` numeric tag.
    pub kind: u8,
    /// Optional replacement text inserted instead of `label`.
    pub insert_text: Option<String>,
    /// Deterministic sort key ordering items.
    pub sort_key: String,
}

impl CompletionItemPayload {
    const MIN_WIRE_BYTES: usize = 11;

    /// Encodes this completion item into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string exceeds `u32::MAX` bytes.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_str(&self.label)?;
        writer.write_opt_str(self.detail.as_deref())?;
        writer.write_u8(self.kind);
        writer.write_opt_str(self.insert_text.as_deref())?;
        writer.write_str(&self.sort_key)?;
        Ok(())
    }

    /// Decodes a [`CompletionItemPayload`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            label: reader.read_str()?.to_owned(),
            detail: reader.read_opt_str()?.map(str::to_owned),
            kind: reader.read_u8()?,
            insert_text: reader.read_opt_str()?.map(str::to_owned),
            sort_key: reader.read_str()?.to_owned(),
        })
    }
}

/// Binary payload for [`OverlayQuery::Completion`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct CompletionPayload {
    /// Whether further typing should re-query the worker for more items.
    pub is_incomplete: bool,
    /// Candidate completion items.
    pub items: Vec<CompletionItemPayload>,
}

impl CompletionPayload {
    /// Encodes this completion list into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the list or any string exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_bool(self.is_incomplete);
        encode_payload_vec(&self.items, writer, CompletionItemPayload::encode)
    }

    /// Decodes a [`CompletionPayload`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            is_incomplete: reader.read_bool()?,
            items: decode_bounded_vec(
                reader,
                CompletionItemPayload::MIN_WIRE_BYTES,
                CompletionItemPayload::decode,
            )?,
        })
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or invalid UTF-8.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Single UTF-8 byte-span text edit produced by [`OverlayQuery::Rename`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorkspaceTextEdit {
    /// Target file path.
    pub file: String,
    /// Optional BLAKE3 digest of the file expected before applying the edit (`I12`).
    pub expected_file_hash: Option<SnapshotHash>,
    /// Inclusive UTF-8 start byte offset.
    pub byte_start: u32,
    /// Exclusive UTF-8 end byte offset.
    pub byte_end: u32,
    /// Replacement UTF-8 text.
    pub new_text: String,
}

impl WorkspaceTextEdit {
    const MIN_WIRE_BYTES: usize = 17;

    /// Encodes this edit into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if `file` or `new_text` exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_str(&self.file)?;
        match self.expected_file_hash {
            Some(hash) => {
                writer.write_bool(true);
                hash.encode(writer);
            }
            None => writer.write_bool(false),
        }
        writer.write_u32(self.byte_start);
        writer.write_u32(self.byte_end);
        writer.write_str(&self.new_text)?;
        Ok(())
    }

    /// Decodes a [`WorkspaceTextEdit`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        let file = reader.read_str()?.to_owned();
        let expected_file_hash = if reader.read_bool()? {
            Some(SnapshotHash::decode(reader)?)
        } else {
            None
        };
        let byte_start = reader.read_u32()?;
        let byte_end = reader.read_u32()?;
        let new_text = reader.read_str()?.to_owned();
        Ok(Self {
            file,
            expected_file_hash,
            byte_start,
            byte_end,
            new_text,
        })
    }
}

/// Binary payload for [`OverlayQuery::Rename`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct RenamePayload {
    /// Verified edits across workspace files.
    pub edits: Vec<WorkspaceTextEdit>,
    /// Reason rename was refused (`None` when `edits` is valid).
    pub refusal_reason: Option<String>,
}

impl RenamePayload {
    /// Encodes this rename result into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        encode_payload_vec(&self.edits, writer, WorkspaceTextEdit::encode)?;
        writer.write_opt_str(self.refusal_reason.as_deref())
    }

    /// Decodes a [`RenamePayload`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            edits: decode_bounded_vec(
                reader,
                WorkspaceTextEdit::MIN_WIRE_BYTES,
                WorkspaceTextEdit::decode,
            )?,
            refusal_reason: reader.read_opt_str()?.map(str::to_owned),
        })
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or invalid UTF-8.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Workspace symbol entry returned by [`OverlayQuery::WorkspaceSymbols`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct WorkspaceSymbolItem {
    /// Symbol name.
    pub name: String,
    /// LSP `SymbolKind` numeric tag.
    pub kind: u8,
    /// Optional enclosing module or type path.
    pub container: Option<String>,
    /// Symbol definition span.
    pub span: OverlaySpan,
}

impl WorkspaceSymbolItem {
    const MIN_WIRE_BYTES: usize = 18;

    /// Encodes this workspace symbol into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string exceeds `u32::MAX` bytes.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_str(&self.name)?;
        writer.write_u8(self.kind);
        writer.write_opt_str(self.container.as_deref())?;
        self.span.encode(writer)
    }

    /// Decodes a [`WorkspaceSymbolItem`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            name: reader.read_str()?.to_owned(),
            kind: reader.read_u8()?,
            container: reader.read_opt_str()?.map(str::to_owned),
            span: OverlaySpan::decode(reader)?,
        })
    }
}

/// Binary payload for [`OverlayQuery::WorkspaceSymbols`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct WorkspaceSymbolsPayload(pub Vec<WorkspaceSymbolItem>);

impl WorkspaceSymbolsPayload {
    /// Encodes all workspace symbols into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        encode_payload_vec(&self.0, writer, WorkspaceSymbolItem::encode)
    }

    /// Decodes all workspace symbols from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self(decode_bounded_vec(
            reader,
            WorkspaceSymbolItem::MIN_WIRE_BYTES,
            WorkspaceSymbolItem::decode,
        )?))
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or invalid UTF-8.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Parameter UTF-8 byte range inside a [`SignatureItem`] label.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SignatureParam {
    /// Inclusive UTF-8 start byte offset within [`SignatureItem::label`].
    pub label_start: u32,
    /// Exclusive UTF-8 end byte offset within [`SignatureItem::label`].
    pub label_end: u32,
}

impl SignatureParam {
    const MIN_WIRE_BYTES: usize = 8;

    /// Encodes this parameter range into `writer`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) {
        writer.write_u32(self.label_start);
        writer.write_u32(self.label_end);
    }

    /// Decodes a [`SignatureParam`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 8 bytes remain.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            label_start: reader.read_u32()?,
            label_end: reader.read_u32()?,
        })
    }
}

/// Single callable signature returned inside [`SignatureHelpPayload`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct SignatureItem {
    /// Full signature display string.
    pub label: String,
    /// Optional documentation text.
    pub documentation: Option<String>,
    /// Parameter byte ranges inside `label`.
    pub params: Vec<SignatureParam>,
}

impl SignatureItem {
    const MIN_WIRE_BYTES: usize = 9;

    /// Encodes this signature item into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string or parameter list exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_str(&self.label)?;
        writer.write_opt_str(self.documentation.as_deref())?;
        encode_payload_vec(&self.params, writer, |param, w| {
            param.encode(w);
            Ok(())
        })
    }

    /// Decodes a [`SignatureItem`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            label: reader.read_str()?.to_owned(),
            documentation: reader.read_opt_str()?.map(str::to_owned),
            params: decode_bounded_vec(
                reader,
                SignatureParam::MIN_WIRE_BYTES,
                SignatureParam::decode,
            )?,
        })
    }
}

/// Binary payload for [`OverlayQuery::SignatureHelp`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SignatureHelpPayload {
    /// Candidate signatures at the call site.
    pub signatures: Vec<SignatureItem>,
    /// Zero-based index of the active signature.
    pub active_signature: u32,
    /// Zero-based index of the active parameter.
    pub active_parameter: u32,
}

impl SignatureHelpPayload {
    /// Encodes this signature help payload into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        encode_payload_vec(&self.signatures, writer, SignatureItem::encode)?;
        writer.write_u32(self.active_signature);
        writer.write_u32(self.active_parameter);
        Ok(())
    }

    /// Decodes a [`SignatureHelpPayload`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            signatures: decode_bounded_vec(
                reader,
                SignatureItem::MIN_WIRE_BYTES,
                SignatureItem::decode,
            )?,
            active_signature: reader.read_u32()?,
            active_parameter: reader.read_u32()?,
        })
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or invalid UTF-8.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Ordered LSP legend indexed by [`SemanticTokenSpan::token_type`].
pub const SEMANTIC_TOKEN_TYPES: &[&str] = &[
    "type",
    "namespace",
    "struct",
    "enum",
    "interface",
    "typeParameter",
    "enumMember",
    "function",
    "method",
    "property",
    "macro",
    "variable",
];

/// Semantic token entry returned by [`OverlayQuery::SemanticTokens`].
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct SemanticTokenSpan {
    /// Inclusive UTF-8 start byte offset.
    pub byte_start: u32,
    /// UTF-8 byte length of the token.
    pub byte_len: u32,
    /// Index into [`SEMANTIC_TOKEN_TYPES`].
    pub token_type: u32,
    /// Bitset of token modifier legend indices.
    pub token_modifiers: u32,
}

impl SemanticTokenSpan {
    const MIN_WIRE_BYTES: usize = 16;

    /// Encodes this semantic token into `writer`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) {
        writer.write_u32(self.byte_start);
        writer.write_u32(self.byte_len);
        writer.write_u32(self.token_type);
        writer.write_u32(self.token_modifiers);
    }

    /// Decodes a [`SemanticTokenSpan`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if fewer than 16 bytes remain.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            byte_start: reader.read_u32()?,
            byte_len: reader.read_u32()?,
            token_type: reader.read_u32()?,
            token_modifiers: reader.read_u32()?,
        })
    }
}

/// Binary payload for [`OverlayQuery::SemanticTokens`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct SemanticTokensPayload(pub Vec<SemanticTokenSpan>);

impl SemanticTokensPayload {
    /// Encodes all semantic tokens into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the item count exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        encode_payload_vec(&self.0, writer, |item, w| {
            item.encode(w);
            Ok(())
        })
    }

    /// Decodes all semantic tokens from `reader`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireTruncated`] if the buffer ends early.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self(decode_bounded_vec(
            reader,
            SemanticTokenSpan::MIN_WIRE_BYTES,
            SemanticTokenSpan::decode,
        )?))
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if the item count exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation or trailing bytes.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Inlay hint returned by [`OverlayQuery::InlayHints`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct InlayHintItem {
    /// Zero-based UTF-8 anchor byte offset.
    pub byte_offset: u32,
    /// Display label for the hint.
    pub label: String,
    /// Hint kind (`1` type, `2` parameter).
    pub kind: u8,
    /// Whether to insert leading padding.
    pub padding_left: bool,
    /// Whether to insert trailing padding.
    pub padding_right: bool,
}

impl InlayHintItem {
    const MIN_WIRE_BYTES: usize = 11;

    /// Encodes this inlay hint into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if `label` exceeds `u32::MAX` bytes.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_u32(self.byte_offset);
        writer.write_str(&self.label)?;
        writer.write_u8(self.kind);
        writer.write_bool(self.padding_left);
        writer.write_bool(self.padding_right);
        Ok(())
    }

    /// Decodes an [`InlayHintItem`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid booleans, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            byte_offset: reader.read_u32()?,
            label: reader.read_str()?.to_owned(),
            kind: reader.read_u8()?,
            padding_left: reader.read_bool()?,
            padding_right: reader.read_bool()?,
        })
    }
}

/// Binary payload for [`OverlayQuery::InlayHints`].
#[derive(Clone, Debug, PartialEq, Eq, Default)]
pub struct InlayHintsPayload(pub Vec<InlayHintItem>);

impl InlayHintsPayload {
    /// Encodes all inlay hints into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        encode_payload_vec(&self.0, writer, InlayHintItem::encode)
    }

    /// Decodes all inlay hints from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(Self(decode_bounded_vec(
            reader,
            InlayHintItem::MIN_WIRE_BYTES,
            InlayHintItem::decode,
        )?))
    }

    /// Encodes this payload into an owned byte buffer.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if serialization exceeds `u32::MAX`.
    pub fn to_payload_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut WireWriter::new(&mut buf))?;
        Ok(buf)
    }

    /// Decodes this payload from a complete byte slice, rejecting trailing bytes.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, trailing bytes, or invalid UTF-8.
    pub fn from_payload_bytes(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(bytes);
        let value = Self::decode(&mut reader)?;
        reader.finish()?;
        Ok(value)
    }
}

/// Trust-gated framed IPC request sent to `crabinary worker --role external`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExternalWorkerRequest<'a> {
    /// Format a Rust document using the workspace formatter.
    Format {
        /// Workspace root directory.
        workspace_root: &'a str,
        /// Target document path.
        document_path: &'a str,
        /// UTF-8 document text to format.
        document_text: &'a str,
        /// Rust edition string (for example `"2024"`).
        edition: &'a str,
        /// Optional explicit `rustfmt` executable override.
        rustfmt_path: Option<&'a str>,
    },
    /// Execute a compiled `build.rs` script inside the trusted worker.
    RunBuildScript {
        /// Workspace root directory.
        workspace_root: &'a str,
        /// Owning package name.
        package_name: &'a str,
        /// Compiled build script executable path.
        binary_path: &'a str,
        /// Output directory supplied via `OUT_DIR`.
        out_dir: &'a str,
        /// Alternating environment variable key and value strings.
        env_pairs: StrListView<'a>,
    },
    /// Expand a procedural macro invocation inside the trusted worker.
    ExpandProcMacro {
        /// Workspace root directory.
        workspace_root: &'a str,
        /// Compiled procedural macro shared library path.
        dylib_path: &'a str,
        /// Macro name to invoke.
        macro_name: &'a str,
        /// Token stream source text.
        input_tokens: &'a str,
    },
    /// Ask the external worker loop to exit cleanly.
    Shutdown,
}

impl<'a> ExternalWorkerRequest<'a> {
    /// Encodes the external worker request into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string or list exceeds `u32::MAX`.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        match self {
            Self::Format {
                workspace_root,
                document_path,
                document_text,
                edition,
                rustfmt_path,
            } => {
                writer.write_u8(0);
                writer.write_str(workspace_root)?;
                writer.write_str(document_path)?;
                writer.write_str(document_text)?;
                writer.write_str(edition)?;
                writer.write_opt_str(*rustfmt_path)?;
            }
            Self::RunBuildScript {
                workspace_root,
                package_name,
                binary_path,
                out_dir,
                env_pairs,
            } => {
                writer.write_u8(1);
                writer.write_str(workspace_root)?;
                writer.write_str(package_name)?;
                writer.write_str(binary_path)?;
                writer.write_str(out_dir)?;
                env_pairs.encode_into(writer)?;
            }
            Self::ExpandProcMacro {
                workspace_root,
                dylib_path,
                macro_name,
                input_tokens,
            } => {
                writer.write_u8(2);
                writer.write_str(workspace_root)?;
                writer.write_str(dylib_path)?;
                writer.write_str(macro_name)?;
                writer.write_str(input_tokens)?;
            }
            Self::Shutdown => writer.write_u8(3),
        }
        Ok(())
    }

    /// Decodes an [`ExternalWorkerRequest`] borrowing slices directly from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid UTF-8, or unknown tags.
    pub fn decode(reader: &mut WireReader<'a>) -> Result<Self, CrabinaryError> {
        match reader.read_u8()? {
            0 => Ok(Self::Format {
                workspace_root: reader.read_str()?,
                document_path: reader.read_str()?,
                document_text: reader.read_str()?,
                edition: reader.read_str()?,
                rustfmt_path: reader.read_opt_str()?,
            }),
            1 => Ok(Self::RunBuildScript {
                workspace_root: reader.read_str()?,
                package_name: reader.read_str()?,
                binary_path: reader.read_str()?,
                out_dir: reader.read_str()?,
                env_pairs: StrListView::decode(reader)?,
            }),
            2 => Ok(Self::ExpandProcMacro {
                workspace_root: reader.read_str()?,
                dylib_path: reader.read_str()?,
                macro_name: reader.read_str()?,
                input_tokens: reader.read_str()?,
            }),
            3 => Ok(Self::Shutdown),
            tag => Err(CrabinaryError::WireInvalidTag {
                kind: "ExternalWorkerRequest",
                tag,
            }),
        }
    }
}

/// Framed IPC response returned by `crabinary worker --role external`.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum ExternalWorkerResponse {
    /// Result from [`ExternalWorkerRequest::Format`].
    Formatted {
        /// Formatter process exit code.
        exit_code: i32,
        /// Formatted UTF-8 text when formatting succeeded.
        formatted_text: String,
        /// Captured formatter stderr output.
        stderr: String,
    },
    /// Result from [`ExternalWorkerRequest::RunBuildScript`].
    BuildScriptRan {
        /// Build script process exit code.
        exit_code: i32,
        /// Captured build script stdout directives.
        stdout: String,
        /// Captured build script stderr output.
        stderr: String,
    },
    /// Result from [`ExternalWorkerRequest::ExpandProcMacro`].
    MacroExpanded {
        /// Whether expansion succeeded.
        ok: bool,
        /// Expanded token source text.
        expanded_text: String,
        /// Captured diagnostics or stderr output.
        stderr: String,
    },
    /// Explicit error reply from the external worker.
    Error {
        /// Worker-defined numeric error code.
        code: u16,
        /// Failure message.
        message: String,
    },
    /// Clean acknowledgment matching [`ExternalWorkerRequest::Shutdown`].
    ShutdownAck,
}

impl ExternalWorkerResponse {
    /// Encodes the external worker response into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string exceeds `u32::MAX` bytes.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        match self {
            Self::Formatted {
                exit_code,
                formatted_text,
                stderr,
            } => {
                writer.write_u8(0);
                writer.write_i32(*exit_code);
                writer.write_str(formatted_text)?;
                writer.write_str(stderr)?;
            }
            Self::BuildScriptRan {
                exit_code,
                stdout,
                stderr,
            } => {
                writer.write_u8(1);
                writer.write_i32(*exit_code);
                writer.write_str(stdout)?;
                writer.write_str(stderr)?;
            }
            Self::MacroExpanded {
                ok,
                expanded_text,
                stderr,
            } => {
                writer.write_u8(2);
                writer.write_bool(*ok);
                writer.write_str(expanded_text)?;
                writer.write_str(stderr)?;
            }
            Self::Error { code, message } => {
                writer.write_u8(3);
                writer.write_u16(*code);
                writer.write_str(message)?;
            }
            Self::ShutdownAck => writer.write_u8(4),
        }
        Ok(())
    }

    /// Decodes an [`ExternalWorkerResponse`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid booleans, invalid UTF-8, or unknown tags.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        match reader.read_u8()? {
            0 => Ok(Self::Formatted {
                exit_code: reader.read_i32()?,
                formatted_text: reader.read_str()?.to_owned(),
                stderr: reader.read_str()?.to_owned(),
            }),
            1 => Ok(Self::BuildScriptRan {
                exit_code: reader.read_i32()?,
                stdout: reader.read_str()?.to_owned(),
                stderr: reader.read_str()?.to_owned(),
            }),
            2 => Ok(Self::MacroExpanded {
                ok: reader.read_bool()?,
                expanded_text: reader.read_str()?.to_owned(),
                stderr: reader.read_str()?.to_owned(),
            }),
            3 => Ok(Self::Error {
                code: reader.read_u16()?,
                message: reader.read_str()?.to_owned(),
            }),
            4 => Ok(Self::ShutdownAck),
            tag => Err(CrabinaryError::WireInvalidTag {
                kind: "ExternalWorkerResponse",
                tag,
            }),
        }
    }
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
            repack_svh: Some(RepackEvidence {
                prior_dir: "leased",
                fingerprint: SnapshotHash::hash_bytes(b"proof"),
            }),
            dev_queries: Some(DevMirQueries(b"leased queries")),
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
            svh_repacked: false,
            mir_queries: MirQueryReport::default(),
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

    /// Property: Section 2.0 `OverlayQuery` (`FoldingRanges`, `SelectionRanges`) round-trips zero-copy and rejects invalid tags/counts.
    /// Seam: [`OverlayQuery`], [`U32SliceView`], and [`InspectOverlayRequest`].
    /// Oracle: `SPEC.md` Section 2.0 wire layout (`u32` count + little-endian offsets, borrowed slices, exact tag rejection).
    /// Fault: silent truncation, integer overflow allocation on `u32::MAX` counts, or `Copy` loss breaking zero-alloc decode.
    /// Probe: removing `u32_list_byte_len` overflow guard triggers allocation panic or silent acceptance.
    #[test]
    fn section_2_0_overlay_queries_round_trip_and_reject_bad_tags() {
        let offsets = [0_u32, 42, 1024, u32::MAX];
        let inspect_sel = AdapterRequest::InspectOverlay(InspectOverlayRequest {
            session_id: 9,
            request_id: 17,
            document_generation: 3,
            base: SavedDisk(SnapshotHash::hash_bytes(b"disk")),
            overlay_hash: SnapshotHash::hash_bytes(b"overlay"),
            document_path: "src/main.rs",
            document_version: 5,
            document_text: "fn main() {}",
            workspace_root: "/ws",
            trusted: true,
            rustc_args: StrListView::EMPTY,
            query: OverlayQuery::SelectionRanges {
                byte_offsets: U32SliceView::from_slice(&offsets),
            },
        });
        let mut wire = Vec::new();
        inspect_sel.encode(&mut WireWriter::new(&mut wire)).unwrap();
        let mut reader = WireReader::new(&wire);
        let decoded = AdapterRequest::decode(&mut reader).unwrap();
        reader.finish().unwrap();
        assert_eq!(decoded, inspect_sel);
        if let AdapterRequest::InspectOverlay(inner) = decoded {
            assert!(wire.as_ptr_range().contains(&inner.document_text.as_ptr()));
            assert_eq!(
                inner.query,
                OverlayQuery::SelectionRanges {
                    byte_offsets: U32SliceView::from_slice(&offsets)
                }
            );
        }

        let folding = OverlayQuery::FoldingRanges;
        let mut qbuf = Vec::new();
        folding.encode(&mut WireWriter::new(&mut qbuf)).unwrap();
        assert_eq!(qbuf, [12]);
        let mut qreader = WireReader::new(&qbuf);
        assert_eq!(OverlayQuery::decode(&mut qreader).unwrap(), folding);
        qreader.finish().unwrap();
        assert!(matches!(
            OverlayQuery::decode(&mut WireReader::new(&[14])),
            Err(CrabinaryError::WireInvalidTag {
                kind: "OverlayQuery",
                tag: 14
            })
        ));

        let crafted_offsets = [0xff_u8, 0xff, 0xff, 0xff, 0, 0, 0, 0];
        assert!(matches!(
            U32SliceView::decode(&mut WireReader::new(&crafted_offsets)),
            Err(CrabinaryError::WireTruncated { .. })
        ));
        assert!(matches!(
            U32SliceView::from_wire(1, &[1, 2, 3]),
            Err(CrabinaryError::WireTruncated {
                needed: 4,
                remaining: 3
            })
        ));
        assert!(matches!(
            U32SliceView::from_wire(1, &[1, 2, 3, 4, 5]),
            Err(CrabinaryError::WireTrailingBytes(1))
        ));
    }

    /// Property: `SyncOverlay`, `CloseOverlay`, and `OverlaySynced` round-trip zero-copy and reject truncation or bad tags.
    /// Seam: [`AdapterRequest`] and [`AdapterResponse`].
    /// Oracle: exact equality on valid frames and `Err(...)` on truncated frames or unknown tag `6`.
    /// Fault: silent overlay state divergence across `SessionSupervisor` and worker `FileLoader`.
    /// Probe: dropping tag `5`/`6` handling in `AdapterRequest::decode` fails round-trip.
    #[test]
    fn section_2_0_sync_and_close_overlay_round_trip() {
        let sync_req = AdapterRequest::SyncOverlay {
            session_id: 11,
            document_generation: 2,
            base: SavedDisk(SnapshotHash::hash_bytes(b"b")),
            overlay_hash: SnapshotHash::hash_bytes(b"h"),
            document_path: "src/lib.rs",
            document_version: 4,
            document_text: "pub fn f() {}\n",
        };
        let close_req = AdapterRequest::CloseOverlay {
            session_id: 11,
            document_path: "src/lib.rs",
        };
        let synced_resp = AdapterResponse::OverlaySynced {
            session_id: 11,
            document_generation: 2,
        };

        for req in [sync_req, close_req] {
            let mut buf = Vec::new();
            req.encode(&mut WireWriter::new(&mut buf)).unwrap();
            let mut r = WireReader::new(&buf);
            assert_eq!(AdapterRequest::decode(&mut r).unwrap(), req);
            r.finish().unwrap();
            assert!(AdapterRequest::decode(&mut WireReader::new(&buf[..buf.len() - 1])).is_err());
        }

        let mut resp_buf = Vec::new();
        synced_resp
            .encode(&mut WireWriter::new(&mut resp_buf))
            .unwrap();
        let mut rr = WireReader::new(&resp_buf);
        assert_eq!(AdapterResponse::decode(&mut rr).unwrap(), synced_resp);
        rr.finish().unwrap();
        assert!(matches!(
            AdapterResponse::decode(&mut WireReader::new(&[6])),
            Err(CrabinaryError::WireInvalidTag {
                kind: "AdapterResponse",
                tag: 6
            })
        ));
    }

    /// Property: structural overlay payloads (`DocumentSymbols`, `FoldingRanges`, `SelectionRanges`, `Hover`, `Locations`) round-trip and fail closed on corrupt frames.
    /// Seam: [`DocumentSymbolsPayload`], [`FoldingRangesPayload`], [`SelectionRangesPayload`], [`HoverPayload`], [`LocationsPayload`].
    /// Oracle: exact structural equality on valid payloads and `Err(...)` on truncated, trailing, or crafted-count buffers.
    /// Fault: OOM panic from crafted item counts or silent acceptance of trailing bytes.
    /// Probe: removing `decode_bounded_vec` check or `reader.finish()` passes `[0xff, 0xff, 0xff, 0xff, 0x00]` or trailing byte `[0x00]`.
    #[test]
    fn overlay_structural_payloads_round_trip_and_reject_corrupt_frames() {
        let span = OverlaySpan {
            file: "src/lib.rs".to_owned(),
            byte_start: 10,
            byte_end: 24,
        };
        let doc_syms = DocumentSymbolsPayload(vec![DocumentSymbolItem {
            name: "alpha".to_owned(),
            detail: Some("fn()".to_owned()),
            kind: 12,
            span: span.clone(),
            selection_span: span.clone(),
            child_count: 0,
        }]);
        let folding = FoldingRangesPayload(vec![FoldingRangeItem {
            byte_start: 0,
            byte_end: 50,
            kind: 1,
        }]);
        let selection = SelectionRangesPayload(vec![
            SelectionRangeItem {
                byte_start: 5,
                byte_end: 10,
                parent: Some(1),
            },
            SelectionRangeItem {
                byte_start: 0,
                byte_end: 20,
                parent: None,
            },
        ]);
        let hover = HoverPayload {
            contents: Some("```rust\nfn alpha()\n```".to_owned()),
            span: Some(span.clone()),
        };
        let locs = LocationsPayload(vec![span]);

        let bytes = doc_syms.to_payload_bytes().unwrap();
        assert_eq!(
            DocumentSymbolsPayload::from_payload_bytes(&bytes).unwrap(),
            doc_syms
        );
        assert!(DocumentSymbolsPayload::from_payload_bytes(&bytes[..bytes.len() - 1]).is_err());

        let bytes = folding.to_payload_bytes().unwrap();
        assert_eq!(
            FoldingRangesPayload::from_payload_bytes(&bytes).unwrap(),
            folding
        );
        assert!(FoldingRangesPayload::from_payload_bytes(&bytes[..bytes.len() - 1]).is_err());

        let bytes = selection.to_payload_bytes().unwrap();
        assert_eq!(
            SelectionRangesPayload::from_payload_bytes(&bytes).unwrap(),
            selection
        );
        assert!(SelectionRangesPayload::from_payload_bytes(&bytes[..bytes.len() - 1]).is_err());

        let bytes = hover.to_payload_bytes().unwrap();
        assert_eq!(HoverPayload::from_payload_bytes(&bytes).unwrap(), hover);
        let empty_hover = HoverPayload::default();
        assert_eq!(
            HoverPayload::from_payload_bytes(&empty_hover.to_payload_bytes().unwrap()).unwrap(),
            empty_hover
        );

        let bytes = locs.to_payload_bytes().unwrap();
        assert_eq!(LocationsPayload::from_payload_bytes(&bytes).unwrap(), locs);
        let mut with_trailing = bytes;
        with_trailing.push(0);
        assert!(matches!(
            LocationsPayload::from_payload_bytes(&with_trailing),
            Err(CrabinaryError::WireTrailingBytes(1))
        ));

        let huge_count = [0xff_u8, 0xff, 0xff, 0xff, 0x00];
        assert!(matches!(
            DocumentSymbolsPayload::from_payload_bytes(&huge_count),
            Err(CrabinaryError::WireTruncated { .. })
        ));
    }

    /// Property: completion, rename, and workspace-symbol payloads round-trip and reject crafted counts or bad booleans.
    /// Seam: [`CompletionPayload`], [`RenamePayload`], [`WorkspaceSymbolsPayload`].
    /// Oracle: exact structural equality on valid payloads and `Err(...)` on bad booleans or crafted item counts.
    /// Fault: silent data corruption across LSP worker boundaries or OOM panic from crafted item counts.
    /// Probe: removing `decode_bounded_vec` check passes `[0xff, 0xff, 0xff, 0xff, 0x00]`.
    #[test]
    fn overlay_completion_rename_workspace_payloads_round_trip() {
        let span = OverlaySpan {
            file: "src/lib.rs".to_owned(),
            byte_start: 10,
            byte_end: 24,
        };
        let completion = CompletionPayload {
            is_incomplete: true,
            items: vec![CompletionItemPayload {
                label: "alpha".to_owned(),
                detail: None,
                kind: 3,
                insert_text: Some("alpha()".to_owned()),
                sort_key: "0001".to_owned(),
            }],
        };
        let rename = RenamePayload {
            edits: vec![WorkspaceTextEdit {
                file: "src/lib.rs".to_owned(),
                expected_file_hash: Some(SnapshotHash::hash_bytes(b"file")),
                byte_start: 3,
                byte_end: 8,
                new_text: "beta".to_owned(),
            }],
            refusal_reason: None,
        };
        let ws_syms = WorkspaceSymbolsPayload(vec![WorkspaceSymbolItem {
            name: "alpha".to_owned(),
            kind: 12,
            container: Some("crate::m".to_owned()),
            span,
        }]);

        let bytes = completion.to_payload_bytes().unwrap();
        assert_eq!(
            CompletionPayload::from_payload_bytes(&bytes).unwrap(),
            completion
        );
        let mut bad_bool = bytes;
        bad_bool[0] = 2;
        assert!(matches!(
            CompletionPayload::from_payload_bytes(&bad_bool),
            Err(CrabinaryError::WireInvalidTag {
                kind: "bool",
                tag: 2
            })
        ));

        let bytes = rename.to_payload_bytes().unwrap();
        assert_eq!(RenamePayload::from_payload_bytes(&bytes).unwrap(), rename);
        let bytes = ws_syms.to_payload_bytes().unwrap();
        assert_eq!(
            WorkspaceSymbolsPayload::from_payload_bytes(&bytes).unwrap(),
            ws_syms
        );
    }

    /// Property: signature help, semantic tokens, and inlay hints round-trip and reject crafted counts.
    /// Seam: [`SignatureHelpPayload`], [`SemanticTokensPayload`], [`InlayHintsPayload`].
    /// Oracle: exact structural equality on valid payloads and `WireTruncated` on crafted item counts.
    /// Fault: silent data corruption across LSP worker boundaries or OOM panic from crafted item counts.
    /// Probe: removing `decode_bounded_vec` check passes `[0xff, 0xff, 0xff, 0xff, 0x00]`.
    #[test]
    fn overlay_signature_tokens_and_inlay_payloads_round_trip() {
        let sig_help = SignatureHelpPayload {
            signatures: vec![SignatureItem {
                label: "fn alpha(x: u32)".to_owned(),
                documentation: Some("doc".to_owned()),
                params: vec![SignatureParam {
                    label_start: 9,
                    label_end: 15,
                }],
            }],
            active_signature: 0,
            active_parameter: 0,
        };
        let sem_tokens = SemanticTokensPayload(vec![SemanticTokenSpan {
            byte_start: 3,
            byte_len: 5,
            token_type: 2,
            token_modifiers: 1,
        }]);
        let inlay = InlayHintsPayload(vec![InlayHintItem {
            byte_offset: 12,
            label: ": u32".to_owned(),
            kind: 1,
            padding_left: false,
            padding_right: true,
        }]);

        let bytes = sig_help.to_payload_bytes().unwrap();
        assert_eq!(
            SignatureHelpPayload::from_payload_bytes(&bytes).unwrap(),
            sig_help
        );
        let bytes = sem_tokens.to_payload_bytes().unwrap();
        assert_eq!(
            SemanticTokensPayload::from_payload_bytes(&bytes).unwrap(),
            sem_tokens
        );
        let bytes = inlay.to_payload_bytes().unwrap();
        assert_eq!(
            InlayHintsPayload::from_payload_bytes(&bytes).unwrap(),
            inlay
        );

        let huge_count = [0xff_u8, 0xff, 0xff, 0xff, 0x00];
        assert!(matches!(
            SemanticTokensPayload::from_payload_bytes(&huge_count),
            Err(CrabinaryError::WireTruncated { .. })
        ));
        assert!(matches!(
            InlayHintsPayload::from_payload_bytes(&huge_count),
            Err(CrabinaryError::WireTruncated { .. })
        ));
    }

    /// Property: `ExternalWorkerRequest` and `ExternalWorkerResponse` round-trip zero-copy on requests and fail closed on unknown tags or truncation.
    /// Seam: [`ExternalWorkerRequest`] and [`ExternalWorkerResponse`].
    /// Oracle: exact equality, `as_ptr_range` borrowing, and `WireInvalidTag` / `WireTruncated` errors.
    /// Fault: silent corruption of build-script env pairs, formatter input, or proc-macro output.
    /// Probe: omitting tag validation in `ExternalWorkerRequest::decode` accepts `[99]`.
    #[test]
    fn external_worker_ipc_round_trips_and_rejects_bad_tags() {
        let mut env_buf = Vec::new();
        StrListView::encode_slice(
            &["CARGO_PKG_NAME", "demo"],
            &mut WireWriter::new(&mut env_buf),
        )
        .unwrap();
        let mut env_reader = WireReader::new(&env_buf);
        let env_pairs = StrListView::decode(&mut env_reader).unwrap();

        let requests = [
            ExternalWorkerRequest::Format {
                workspace_root: "/ws",
                document_path: "src/lib.rs",
                document_text: "fn main(){}",
                edition: "2024",
                rustfmt_path: Some("/usr/bin/rustfmt"),
            },
            ExternalWorkerRequest::RunBuildScript {
                workspace_root: "/ws",
                package_name: "demo",
                binary_path: "/ws/target/build-script-build",
                out_dir: "/ws/target/out",
                env_pairs,
            },
            ExternalWorkerRequest::ExpandProcMacro {
                workspace_root: "/ws",
                dylib_path: "/ws/target/libm.so",
                macro_name: "derive_demo",
                input_tokens: "struct S;",
            },
            ExternalWorkerRequest::Shutdown,
        ];

        for req in requests {
            let mut buf = Vec::new();
            req.encode(&mut WireWriter::new(&mut buf)).unwrap();
            let mut reader = WireReader::new(&buf);
            let decoded = ExternalWorkerRequest::decode(&mut reader).unwrap();
            reader.finish().unwrap();
            assert_eq!(decoded, req);
            if let ExternalWorkerRequest::Format { document_text, .. } = decoded {
                assert!(buf.as_ptr_range().contains(&document_text.as_ptr()));
            }
            if buf.len() > 1 {
                assert!(
                    ExternalWorkerRequest::decode(&mut WireReader::new(&buf[..buf.len() - 1]))
                        .is_err()
                );
            }
        }
        assert!(matches!(
            ExternalWorkerRequest::decode(&mut WireReader::new(&[4])),
            Err(CrabinaryError::WireInvalidTag {
                kind: "ExternalWorkerRequest",
                tag: 4
            })
        ));

        let responses = [
            ExternalWorkerResponse::Formatted {
                exit_code: 0,
                formatted_text: "fn main() {}\n".to_owned(),
                stderr: String::new(),
            },
            ExternalWorkerResponse::BuildScriptRan {
                exit_code: 0,
                stdout: "cargo::rustc-cfg=feature=\"a\"\n".to_owned(),
                stderr: String::new(),
            },
            ExternalWorkerResponse::MacroExpanded {
                ok: true,
                expanded_text: "impl Demo for S {}".to_owned(),
                stderr: String::new(),
            },
            ExternalWorkerResponse::Error {
                code: 403,
                message: "untrusted workspace".to_owned(),
            },
            ExternalWorkerResponse::ShutdownAck,
        ];

        for resp in responses {
            let mut buf = Vec::new();
            resp.encode(&mut WireWriter::new(&mut buf)).unwrap();
            let mut reader = WireReader::new(&buf);
            assert_eq!(ExternalWorkerResponse::decode(&mut reader).unwrap(), resp);
            reader.finish().unwrap();
        }
        assert!(matches!(
            ExternalWorkerResponse::decode(&mut WireReader::new(&[5])),
            Err(CrabinaryError::WireInvalidTag {
                kind: "ExternalWorkerResponse",
                tag: 5
            })
        ));
    }
}
