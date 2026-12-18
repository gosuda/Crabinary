//! Logical `WORKSPACE`/`TARGET` path remapping, `K1` hashing, and checksummed `GenerationManifest` binary codecs.

use std::fs;
use std::io::Read;
use std::path::{Component, Path, PathBuf};

use crate::adapter::{
    ArtifactKind, CodegenPath, ConfigId, I09Summary, I10Summary, ReadLogView, SealedReadLog,
    SnapshotHash, UnitId,
};
use crate::cache::policy::RejectionReason;
use crate::error::CrabinaryError;
use crate::wire::{WIRE_MAGIC, WIRE_VERSION, WireReader, WireWriter};

/// Logical path token substituting the active workspace checkout root.
pub const LOGICAL_WORKSPACE: &str = "$WORKSPACE";

/// Logical path token substituting the active Cargo target output directory.
pub const LOGICAL_TARGET: &str = "$TARGET";

/// Current binary format version for persisted generation manifests.
pub const MANIFEST_FORMAT_VERSION: u32 = 1;

const MANIFEST_MAGIC: [u8; 4] = *b"CBGM";
const MANIFEST_CHECKSUM_LEN: usize = 32;
const MANIFEST_MIN_BYTES: usize = 4 + 4 + 2 + 4 + MANIFEST_CHECKSUM_LEN;

fn logical_roots<'a>(
    workspace_root: &'a Path,
    target_dir: &'a Path,
) -> [(&'a Path, &'static str); 2] {
    let target_first = target_dir.components().count() >= workspace_root.components().count();
    if target_first {
        [
            (target_dir, LOGICAL_TARGET),
            (workspace_root, LOGICAL_WORKSPACE),
        ]
    } else {
        [
            (workspace_root, LOGICAL_WORKSPACE),
            (target_dir, LOGICAL_TARGET),
        ]
    }
}

/// Remaps an absolute or relative filesystem path into a checkout-independent logical string.
#[must_use]
pub fn remap_to_logical(path: &Path, workspace_root: &Path, target_dir: &Path) -> String {
    for (root, token) in logical_roots(workspace_root, target_dir) {
        if let Ok(rel) = path.strip_prefix(root) {
            if rel.as_os_str().is_empty() {
                return token.to_owned();
            }
            return format!("{token}/{}", rel.to_string_lossy());
        }
    }
    path.to_string_lossy().into_owned()
}

/// Resolves a logical `$WORKSPACE`/`$TARGET` path string back to a concrete checkout path.
#[must_use]
pub fn remap_from_logical(logical: &str, workspace_root: &Path, target_dir: &Path) -> PathBuf {
    if logical == LOGICAL_TARGET {
        return target_dir.to_path_buf();
    }
    if let Some(rest) = logical.strip_prefix("$TARGET/") {
        return target_dir.join(rest);
    }
    if logical == LOGICAL_WORKSPACE {
        return workspace_root.to_path_buf();
    }
    if let Some(rest) = logical.strip_prefix("$WORKSPACE/") {
        return workspace_root.join(rest);
    }
    PathBuf::from(logical)
}

/// Validates that a relative path component inside a manifest contains no parent traversal or root prefixes.
#[must_use]
pub fn is_safe_relative_subpath(rel: &Path) -> bool {
    let bytes = rel.as_os_str().as_encoded_bytes();
    !bytes.is_empty()
        && !bytes.contains(&0)
        && !bytes.contains(&b'\\')
        && bytes
            .split(|b| *b == b'/')
            .all(|part| !part.is_empty() && part != b"." && part != b"..")
        && rel
            .components()
            .all(|comp| matches!(comp, Component::Normal(_)))
}

/// Remaps a compiler argument that may embed `workspace_root` or `target_dir` prefixes.
#[must_use]
pub fn remap_arg_to_logical(arg: &str, workspace_root: &Path, target_dir: &Path) -> String {
    if let Some((flag, value)) = arg.split_once('=') {
        let mapped = remap_to_logical(Path::new(value), workspace_root, target_dir);
        return format!("{flag}={mapped}");
    }
    remap_to_logical(Path::new(arg), workspace_root, target_dir)
}

/// Upstream dependency identity (`K1` and artifact digest) contributing to a consumer's `K1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct UpstreamArtifactKey<'a> {
    /// Extern crate name passed to `rustc`.
    pub crate_name: &'a str,
    /// Upstream dependency `K1` digest.
    pub k1: SnapshotHash,
    /// Upstream artifact bytes digest.
    pub artifact_digest: SnapshotHash,
}

/// Inputs used to compute a unit's level-1 cache key `K1`.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct K1Input<'a> {
    /// Toolchain version identifier (`rustc` + adapter version).
    pub tool_version: &'a str,
    /// Planner unit identifier.
    pub unit_id: UnitId,
    /// Effective configuration identifier.
    pub config_id: ConfigId,
    /// Code generation route (`Reference` or `DevPolicy`).
    pub codegen_path: CodegenPath,
    /// Active workspace root for logical path remapping.
    pub workspace_root: &'a Path,
    /// Active Cargo target directory for logical path remapping.
    pub target_dir: &'a Path,
    /// Path to the unit's crate root source file.
    pub crate_root: &'a Path,
    /// Content digest of the build script's `OUT_DIR` tree.
    pub out_dir_hash: SnapshotHash,
    /// Effective compiler arguments.
    pub rustc_args: &'a [&'a str],
    /// Effective environment variable `(key, value)` pairs.
    pub env_pairs: &'a [(&'a str, &'a str)],
    /// Upstream `--extern` dependency keys.
    pub upstream: &'a [UpstreamArtifactKey<'a>],
}

fn hash_path(hasher: &mut blake3::Hasher, path: &Path, roots: &[(&Path, &str); 2]) {
    for &(root, token) in roots {
        if let Ok(rel) = path.strip_prefix(root) {
            hash_str_field(hasher, token);
            hash_bytes_field(hasher, rel.as_os_str().as_encoded_bytes());
            return;
        }
    }
    hash_str_field(hasher, "");
    hash_bytes_field(hasher, path.as_os_str().as_encoded_bytes());
}

/// Computes the checkout-independent level-1 cache key `K1`.
#[must_use]
pub fn compute_k1(input: &K1Input<'_>) -> SnapshotHash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"crabinary-k1-v2\0");
    hash_str_field(&mut hasher, input.tool_version);
    hasher.update(input.unit_id.0.as_bytes());
    hasher.update(input.config_id.0.as_bytes());
    let mut path_buf = Vec::with_capacity(16);
    input
        .codegen_path
        .encode(&mut WireWriter::new(&mut path_buf));
    hash_bytes_field(&mut hasher, &path_buf);

    let roots = logical_roots(input.workspace_root, input.target_dir);
    hash_path(&mut hasher, input.crate_root, &roots);
    hasher.update(input.out_dir_hash.as_bytes());

    hash_usize(&mut hasher, input.rustc_args.len());
    for arg in input.rustc_args {
        let (flag, value) = arg
            .split_once('=')
            .map_or(("", *arg), |(name, path)| (&arg[..=name.len()], path));
        hash_str_field(&mut hasher, flag);
        hash_path(&mut hasher, Path::new(value), &roots);
    }

    hash_usize(&mut hasher, input.env_pairs.len());
    for (key, value) in input.env_pairs {
        hash_str_field(&mut hasher, key);
        if *key == "CARGO_MANIFEST_DIR" {
            hash_path(&mut hasher, Path::new(value), &roots);
        } else {
            hash_str_field(&mut hasher, value);
        }
    }

    hash_usize(&mut hasher, input.upstream.len());
    for dep in input.upstream {
        hash_str_field(&mut hasher, dep.crate_name);
        hasher.update(dep.k1.as_bytes());
        hasher.update(dep.artifact_digest.as_bytes());
    }

    SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
}

/// Computes a deterministic `blake3` digest over all regular files inside `dir`.
///
/// Returns an empty-tree digest if `dir` does not exist.
///
/// # Errors
///
/// Returns [`CrabinaryError::Io`] if directory traversal or file reading fails.
///
/// Returns [`CrabinaryError::InvalidInput`] if a special file or symlink is encountered, as only regular files and directories can be tracked.
pub fn hash_dir_tree(dir: &Path) -> Result<SnapshotHash, CrabinaryError> {
    let mut entries = Vec::new();
    match fs::symlink_metadata(dir) {
        Ok(meta) if meta.is_dir() => collect_dir_files(dir, Path::new(""), &mut entries)?,
        Ok(_) => {
            return Err(CrabinaryError::InvalidInput {
                context: "cache::manifest::hash_dir_tree",
                detail: format!("expected directory at {}", dir.display()),
            });
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {
            return Ok(SnapshotHash::hash_bytes(b"crabinary-empty-tree-v1"));
        }
        Err(err) => return Err(CrabinaryError::io_path("stat dir tree", dir, err)),
    }
    entries.sort_unstable();

    let mut hasher = blake3::Hasher::new();
    hasher.update(b"crabinary-tree-v1\0");
    hash_usize(&mut hasher, entries.len());
    let mut buf = [0_u8; 16 * 1024];
    for rel in entries {
        let full_path = dir.join(&rel);
        hash_bytes_field(&mut hasher, rel.as_os_str().as_encoded_bytes());
        let meta = fs::symlink_metadata(&full_path)
            .map_err(|err| CrabinaryError::io_path("stat tree file", &full_path, err))?;
        hasher.update(&meta.len().to_le_bytes());
        let mut file = fs::File::open(&full_path)
            .map_err(|err| CrabinaryError::io_path("open tree file", &full_path, err))?;
        loop {
            let n = file
                .read(&mut buf)
                .map_err(|err| CrabinaryError::io_path("read tree file", &full_path, err))?;
            if n == 0 {
                break;
            }
            hasher.update(&buf[..n]);
        }
    }
    Ok(SnapshotHash::from_bytes(*hasher.finalize().as_bytes()))
}

fn collect_dir_files(
    base: &Path,
    prefix: &Path,
    out: &mut Vec<PathBuf>,
) -> Result<(), CrabinaryError> {
    let dir_path = if prefix.as_os_str().is_empty() {
        base.to_path_buf()
    } else {
        base.join(prefix)
    };
    let rd = fs::read_dir(&dir_path)
        .map_err(|err| CrabinaryError::io_path("read dir tree", &dir_path, err))?;
    for item in rd {
        let entry =
            item.map_err(|err| CrabinaryError::io_path("read dir entry", &dir_path, err))?;
        let file_type = entry
            .file_type()
            .map_err(|err| CrabinaryError::io_path("read entry type", entry.path(), err))?;
        let rel = prefix.join(entry.file_name());
        if file_type.is_dir() {
            collect_dir_files(base, &rel, out)?;
        } else if file_type.is_file() {
            out.push(rel);
        } else {
            return Err(CrabinaryError::InvalidInput {
                context: "cache::hash_dir_tree",
                detail: format!(
                    "cannot track special file or symlink at {}",
                    entry.path().display()
                ),
            });
        }
    }
    Ok(())
}

/// Metadata for a single output artifact stored or referenced by a [`GenerationManifest`].
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct StoredArtifactEntry {
    /// File role inside the compilation bundle.
    pub kind: ArtifactKind,
    /// Logical path relative to `$WORKSPACE` or `$TARGET`.
    pub logical_path: String,
    /// BLAKE3 digest of the immutable blob bytes (`ZERO` only when `optional_omitted` is `true`).
    pub blob_digest: SnapshotHash,
    /// Logical byte length of the artifact.
    pub byte_len: u64,
    /// Whether absence of this artifact invalidates the generation (`I10`, `I11`).
    pub mandatory: bool,
    /// Whether an optional artifact was intentionally omitted by the storage policy.
    pub optional_omitted: bool,
}

impl StoredArtifactEntry {
    /// Encodes this artifact record into `writer`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if `logical_path` exceeds `u32::MAX` bytes.
    pub fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_u8(self.kind as u8);
        writer.write_str(&self.logical_path)?;
        self.blob_digest.encode(writer);
        writer.write_u64(self.byte_len);
        writer.write_bool(self.mandatory);
        writer.write_bool(self.optional_omitted);
        Ok(())
    }

    /// Decodes a [`StoredArtifactEntry`] from `reader`.
    ///
    /// # Errors
    ///
    /// Returns a wire error on truncation, invalid tags, or invalid UTF-8.
    pub fn decode(reader: &mut WireReader<'_>) -> Result<Self, CrabinaryError> {
        Ok(ArtifactView::decode(reader)?.into())
    }
}

pub(super) struct ArtifactView<'a> {
    pub kind: ArtifactKind,
    pub logical_path: &'a str,
    pub blob_digest: SnapshotHash,
    pub byte_len: u64,
    pub mandatory: bool,
    pub optional_omitted: bool,
}

impl<'a> ArtifactView<'a> {
    fn decode(reader: &mut WireReader<'a>) -> Result<Self, CrabinaryError> {
        Ok(Self {
            kind: artifact_kind_from_tag(reader.read_u8()?)?,
            logical_path: reader.read_str()?,
            blob_digest: SnapshotHash::decode(reader)?,
            byte_len: reader.read_u64()?,
            mandatory: reader.read_bool()?,
            optional_omitted: reader.read_bool()?,
        })
    }
}

impl<'a> From<&'a StoredArtifactEntry> for ArtifactView<'a> {
    fn from(entry: &'a StoredArtifactEntry) -> Self {
        Self {
            kind: entry.kind,
            logical_path: &entry.logical_path,
            blob_digest: entry.blob_digest,
            byte_len: entry.byte_len,
            mandatory: entry.mandatory,
            optional_omitted: entry.optional_omitted,
        }
    }
}

impl From<ArtifactView<'_>> for StoredArtifactEntry {
    fn from(entry: ArtifactView<'_>) -> Self {
        Self {
            kind: entry.kind,
            logical_path: entry.logical_path.to_owned(),
            blob_digest: entry.blob_digest,
            byte_len: entry.byte_len,
            mandatory: entry.mandatory,
            optional_omitted: entry.optional_omitted,
        }
    }
}

/// Checksummed binary manifest describing one published build generation.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct GenerationManifest {
    /// Binary manifest schema version (`MANIFEST_FORMAT_VERSION`).
    pub format_version: u32,
    /// Toolchain and adapter version string.
    pub tool_version: String,
    /// Level-1 key identifying configuration and inputs before file reads.
    pub k1: SnapshotHash,
    /// Build unit identifier.
    pub unit_id: UnitId,
    /// Effective configuration identifier.
    pub config_id: ConfigId,
    /// Code generation route used to produce this generation.
    pub codegen_path: CodegenPath,
    /// Ordered `I04`/`I05` read log validated during lookup.
    pub read_log: SealedReadLog,
    /// Upstream semantic summary (`I09`).
    pub i09: I09Summary,
    /// Object-level reuse summary (`I10`).
    pub i10: I10Summary,
    /// Predecessor generation digests promoted or referenced by this unit.
    pub predecessor_generations: Vec<SnapshotHash>,
    /// Emitted artifacts and mandatory companions.
    pub artifacts: Vec<StoredArtifactEntry>,
    /// `true` only when all requested checks and outputs completed successfully (`I11`).
    pub completion_ok: bool,
}

pub(super) struct ManifestHeader<'a> {
    pub k1: SnapshotHash,
    pub tool_version: &'a str,
    pub unit_id: UnitId,
    pub config_id: ConfigId,
    pub codegen_path: CodegenPath,
    read_log: &'a [u8],
    body: WireReader<'a>,
}

pub(super) struct ManifestView<'a> {
    pub k1: SnapshotHash,
    pub tool_version: &'a str,
    unit_id: UnitId,
    config_id: ConfigId,
    codegen_path: CodegenPath,
    pub read_log: ReadLogView<'a>,
    i09: I09Summary,
    i10: I10Summary,
    pub predecessors: &'a [[u8; 32]],
    artifacts: WireReader<'a>,
    artifact_count: usize,
    pub completion_ok: bool,
}

pub(super) trait ManifestRecord {
    fn predecessors(&self) -> impl ExactSizeIterator<Item = &[u8; 32]>;
    fn artifacts(&self) -> impl Iterator<Item = ArtifactView<'_>> + Clone;
}

impl ManifestRecord for GenerationManifest {
    fn predecessors(&self) -> impl ExactSizeIterator<Item = &[u8; 32]> {
        self.predecessor_generations
            .iter()
            .map(SnapshotHash::as_bytes)
    }

    fn artifacts(&self) -> impl Iterator<Item = ArtifactView<'_>> + Clone {
        self.artifacts.iter().map(ArtifactView::from)
    }
}

impl ManifestRecord for ManifestView<'_> {
    fn predecessors(&self) -> impl ExactSizeIterator<Item = &[u8; 32]> {
        self.predecessors.iter()
    }

    fn artifacts(&self) -> impl Iterator<Item = ArtifactView<'_>> + Clone {
        let mut reader = self.artifacts.clone();
        (0..self.artifact_count).map_while(move |_| ArtifactView::decode(&mut reader).ok())
    }
}

fn generation_key<'a>(
    k1: SnapshotHash,
    read_log: SnapshotHash,
    predecessors: impl ExactSizeIterator<Item = &'a [u8; 32]>,
) -> SnapshotHash {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"crabinary-generation-v2\0");
    hasher.update(k1.as_bytes());
    hasher.update(read_log.as_bytes());
    hash_usize(&mut hasher, predecessors.len());
    for predecessor in predecessors {
        hasher.update(predecessor);
    }
    SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
}

impl ManifestView<'_> {
    pub(super) fn generation_key(&self) -> SnapshotHash {
        generation_key(self.k1, self.read_log.digest, self.predecessors())
    }
}

impl GenerationManifest {
    /// Names a publication by its plan, ordered reads and exact predecessor lineage.
    /// Equal upstream bytes can share a plan without sharing the generation pinned by GC.
    #[must_use]
    pub fn generation_key(&self) -> SnapshotHash {
        generation_key(self.k1, self.read_log.digest(), self.predecessors())
    }

    /// Computes a deterministic digest over mandatory emitted outputs and completion status.
    ///
    /// The digest covers mandatory outputs, not optional admission policy.
    #[must_use]
    pub fn deterministic_outputs_digest(&self) -> SnapshotHash {
        let mut hasher = blake3::Hasher::new();
        hasher.update(b"crabinary-outputs-v1\0");
        hasher.update(&[u8::from(self.completion_ok)]);
        hasher.update(self.i09.combined_hash().as_bytes());
        hasher.update(self.i10.combined_hash().as_bytes());
        let mut mandatory: Vec<_> = self.artifacts.iter().filter(|a| a.mandatory).collect();
        mandatory.sort_unstable_by_key(|a| &a.logical_path);
        hash_usize(&mut hasher, mandatory.len());
        for item in mandatory {
            hasher.update(&[item.kind as u8]);
            hash_str_field(&mut hasher, &item.logical_path);
            hasher.update(item.blob_digest.as_bytes());
            hasher.update(&item.byte_len.to_le_bytes());
        }
        SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
    }

    /// Encodes the manifest body and appends a trailing 32-byte `blake3` checksum into `out`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string or vector exceeds `u32::MAX`.
    pub fn encode(&self, out: &mut Vec<u8>) -> Result<(), CrabinaryError> {
        let start = out.len();
        let mut writer = WireWriter::new(out);
        writer.write_raw(&WIRE_MAGIC);
        writer.write_raw(&MANIFEST_MAGIC);
        writer.write_u16(WIRE_VERSION);
        writer.write_u32(self.format_version);
        writer.write_str(&self.tool_version)?;
        self.k1.encode(&mut writer);
        self.unit_id.0.encode(&mut writer);
        self.config_id.0.encode(&mut writer);
        self.codegen_path.encode(&mut writer);
        self.read_log.encode(&mut writer)?;
        self.i09.encode(&mut writer);
        self.i10.encode(&mut writer);
        writer.write_count(self.predecessor_generations.len())?;
        for pred in &self.predecessor_generations {
            pred.encode(&mut writer);
        }
        writer.write_count(self.artifacts.len())?;
        for artifact in &self.artifacts {
            artifact.encode(&mut writer)?;
        }
        writer.write_bool(self.completion_ok);

        let digest = SnapshotHash::hash_bytes(&out[start..]);
        WireWriter::new(out).write_raw(digest.as_bytes());
        Ok(())
    }

    /// Serializes this manifest with its trailing `blake3` checksum into a new byte vector.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::WireLengthExceeded`] if any string or list exceeds `u32::MAX`.
    pub fn to_bytes(&self) -> Result<Vec<u8>, CrabinaryError> {
        let mut buf = Vec::new();
        self.encode(&mut buf)?;
        Ok(buf)
    }

    /// Decodes a checksummed manifest, classifying format mismatches separately from corruption.
    ///
    /// # Errors
    ///
    /// Returns `(RejectionReason, CrabinaryError)` on header, checksum, or wire failures.
    pub fn decode_classified(bytes: &[u8]) -> Result<Self, (RejectionReason, CrabinaryError)> {
        Ok(ManifestHeader::parse(bytes)?.decode()?.into())
    }

    /// Decodes a checksummed manifest from `bytes`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError`] if checksum, version, or framing checks fail.
    pub fn decode(bytes: &[u8]) -> Result<Self, CrabinaryError> {
        Self::decode_classified(bytes).map_err(|(_, err)| err)
    }
}

impl<'a> ManifestHeader<'a> {
    pub(super) fn parse(bytes: &'a [u8]) -> Result<Self, (RejectionReason, CrabinaryError)> {
        if bytes.len() < MANIFEST_MIN_BYTES {
            let digest = SnapshotHash::hash_bytes(bytes).to_string();
            return Err((
                RejectionReason::CorruptDigest,
                CrabinaryError::CacheCorrupt {
                    digest,
                    detail: "generation manifest truncated below minimum size".to_owned(),
                },
            ));
        }

        let (payload, checksum) = bytes.split_at(bytes.len() - MANIFEST_CHECKSUM_LEN);
        let payload_digest = SnapshotHash::hash_bytes(payload);
        if payload_digest.as_bytes() != checksum {
            return Err((
                RejectionReason::CorruptDigest,
                CrabinaryError::CacheCorrupt {
                    digest: payload_digest.to_string(),
                    detail: "generation manifest blake3 footer checksum mismatch".to_owned(),
                },
            ));
        }

        let mut reader = WireReader::new(payload);
        let err_corrupt = |detail: String| {
            (
                RejectionReason::FormatMismatch,
                CrabinaryError::CacheCorrupt {
                    digest: payload_digest.to_string(),
                    detail,
                },
            )
        };
        let map_wire = |err: CrabinaryError| (RejectionReason::CorruptDigest, err);

        let wire_magic = reader.read_array::<4>().map_err(map_wire)?;
        let manifest_magic = reader.read_array::<4>().map_err(map_wire)?;
        if wire_magic != WIRE_MAGIC || manifest_magic != MANIFEST_MAGIC {
            return Err(err_corrupt("generation manifest magic mismatch".to_owned()));
        }
        let wire_version = reader.read_u16().map_err(map_wire)?;
        let format_version = reader.read_u32().map_err(map_wire)?;
        if wire_version != WIRE_VERSION || format_version != MANIFEST_FORMAT_VERSION {
            return Err(err_corrupt(format!(
                "manifest version ({wire_version}, {format_version}) != ({WIRE_VERSION}, {MANIFEST_FORMAT_VERSION})"
            )));
        }

        let tool_version = reader.read_str().map_err(map_wire)?;
        let k1 = SnapshotHash::decode(&mut reader).map_err(map_wire)?;
        let unit_id = UnitId(SnapshotHash::decode(&mut reader).map_err(map_wire)?);
        let config_id = ConfigId(SnapshotHash::decode(&mut reader).map_err(map_wire)?);
        let codegen_path = CodegenPath::decode(&mut reader).map_err(map_wire)?;
        let read_log = reader.read_bytes().map_err(map_wire)?;
        Ok(Self {
            k1,
            tool_version,
            unit_id,
            config_id,
            codegen_path,
            read_log,
            body: reader,
        })
    }

    pub(super) fn decode(self) -> Result<ManifestView<'a>, (RejectionReason, CrabinaryError)> {
        let map_wire = |err: CrabinaryError| (RejectionReason::CorruptDigest, err);
        let read_log = ReadLogView::parse(self.read_log).map_err(map_wire)?;
        let mut reader = self.body;
        let i09 = I09Summary::decode(&mut reader).map_err(map_wire)?;
        let i10 = I10Summary::decode(&mut reader).map_err(map_wire)?;
        let count = reader.read_count().map_err(map_wire)?;
        let (predecessors, _) = reader
            .read_exact_slice(count.saturating_mul(32))
            .map_err(map_wire)?
            .as_chunks::<32>();
        let artifact_count = reader.read_count().map_err(map_wire)?;
        let artifacts = reader.clone();
        for _ in 0..artifact_count {
            ArtifactView::decode(&mut reader).map_err(map_wire)?;
        }
        let completion_ok = reader.read_bool().map_err(map_wire)?;
        reader.finish().map_err(map_wire)?;
        Ok(ManifestView {
            k1: self.k1,
            tool_version: self.tool_version,
            unit_id: self.unit_id,
            config_id: self.config_id,
            codegen_path: self.codegen_path,
            read_log,
            i09,
            i10,
            predecessors,
            artifacts,
            artifact_count,
            completion_ok,
        })
    }
}

impl From<ManifestView<'_>> for GenerationManifest {
    fn from(view: ManifestView<'_>) -> Self {
        let mut artifacts = Vec::with_capacity(view.artifact_count);
        artifacts.extend(view.artifacts().map(StoredArtifactEntry::from));
        Self {
            format_version: MANIFEST_FORMAT_VERSION,
            tool_version: view.tool_version.to_owned(),
            k1: view.k1,
            unit_id: view.unit_id,
            config_id: view.config_id,
            codegen_path: view.codegen_path,
            read_log: view.read_log.into_owned(),
            i09: view.i09,
            i10: view.i10,
            predecessor_generations: view
                .predecessors
                .iter()
                .copied()
                .map(SnapshotHash::from_bytes)
                .collect(),
            artifacts,
            completion_ok: view.completion_ok,
        }
    }
}

fn artifact_kind_from_tag(tag: u8) -> Result<ArtifactKind, CrabinaryError> {
    match tag {
        0 => Ok(ArtifactKind::Rmeta),
        1 => Ok(ArtifactKind::Rlib),
        2 => Ok(ArtifactKind::Object),
        3 => Ok(ArtifactKind::Dwo),
        4 => Ok(ArtifactKind::Executable),
        5 => Ok(ArtifactKind::DepInfo),
        6 => Ok(ArtifactKind::Other),
        _ => Err(CrabinaryError::WireInvalidTag {
            kind: "ArtifactKind",
            tag,
        }),
    }
}

fn hash_usize(hasher: &mut blake3::Hasher, value: usize) {
    hasher.update(&(value as u64).to_le_bytes());
}

fn hash_bytes_field(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hash_usize(hasher, bytes.len());
    hasher.update(bytes);
}

fn hash_str_field(hasher: &mut blake3::Hasher, text: &str) {
    hash_bytes_field(hasher, text.as_bytes());
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{DepReadEntry, DepReadKind, DevPolicyVersion, PassMask};

    /// Property: `WORKSPACE` and `TARGET` remapping relocates paths identically across distinct checkouts.
    /// Seam: [`remap_to_logical`], [`remap_from_logical`], and [`compute_k1`].
    /// Oracle: identical `K1` across two different checkout roots `/checkout-a` and `/checkout-b`.
    /// Fault: embedding host absolute checkout paths into `K1` or matching `$WORKSPACE` before nested `$TARGET`.
    /// Probe: reversing the prefix check order maps `/checkout-a/target/x` to `$WORKSPACE/target/x` instead of `$TARGET/x`.
    #[test]
    fn logical_path_remapping_and_k1_cross_checkout_invariance() {
        let ws_a = Path::new("/tmp/checkout-alpha");
        let tgt_a = Path::new("/tmp/checkout-alpha/target");
        let ws_b = Path::new("/home/dev/worktrees/beta");
        let tgt_b = Path::new("/home/dev/worktrees/beta/target");

        assert_eq!(
            remap_to_logical(&ws_a.join("src/lib.rs"), ws_a, tgt_a),
            "$WORKSPACE/src/lib.rs"
        );
        assert_eq!(
            remap_to_logical(&tgt_a.join("debug/deps/libfoo.rmeta"), ws_a, tgt_a),
            "$TARGET/debug/deps/libfoo.rmeta"
        );
        assert_eq!(
            remap_from_logical("$TARGET/debug/deps/libfoo.rmeta", ws_b, tgt_b),
            tgt_b.join("debug/deps/libfoo.rmeta")
        );
        assert_eq!(
            remap_from_logical("$WORKSPACE/src/lib.rs", ws_b, tgt_b),
            ws_b.join("src/lib.rs")
        );
        assert!(!is_safe_relative_subpath(Path::new("../escape")));
        assert!(is_safe_relative_subpath(Path::new("debug/deps/a.o")));

        let out_hash = SnapshotHash::hash_bytes(b"out-dir");
        let dep_k1 = SnapshotHash::hash_bytes(b"dep-k1");
        let dep_art = SnapshotHash::hash_bytes(b"dep-rlib");
        let unit_id = UnitId(SnapshotHash::hash_bytes(b"unit"));
        let config_id = ConfigId(SnapshotHash::hash_bytes(b"cfg"));
        let codegen_path = CodegenPath::DevPolicy {
            version: DevPolicyVersion::V1,
            passes: PassMask::ALL,
        };

        let out_flag_a = format!("--out-dir={}", tgt_a.join("debug/deps").display());
        let out_flag_b = format!("--out-dir={}", tgt_b.join("debug/deps").display());
        let crate_a = ws_a.join("src/lib.rs");
        let crate_b = ws_b.join("src/lib.rs");
        let manifest_a = ws_a.to_string_lossy().into_owned();
        let manifest_b = ws_b.to_string_lossy().into_owned();

        let k1_a = compute_k1(&K1Input {
            tool_version: "rustc-1.100.1",
            unit_id,
            config_id,
            codegen_path,
            workspace_root: ws_a,
            target_dir: tgt_a,
            crate_root: &crate_a,
            out_dir_hash: out_hash,
            rustc_args: &["--edition=2024", &out_flag_a],
            env_pairs: &[("CARGO_MANIFEST_DIR", &manifest_a)],
            upstream: &[UpstreamArtifactKey {
                crate_name: "core_dep",
                k1: dep_k1,
                artifact_digest: dep_art,
            }],
        });

        let k1_b = compute_k1(&K1Input {
            tool_version: "rustc-1.100.1",
            unit_id,
            config_id,
            codegen_path,
            workspace_root: ws_b,
            target_dir: tgt_b,
            crate_root: &crate_b,
            out_dir_hash: out_hash,
            rustc_args: &["--edition=2024", &out_flag_b],
            env_pairs: &[("CARGO_MANIFEST_DIR", &manifest_b)],
            upstream: &[UpstreamArtifactKey {
                crate_name: "core_dep",
                k1: dep_k1,
                artifact_digest: dep_art,
            }],
        });

        assert_eq!(k1_a, k1_b);
    }

    /// Property: binary manifest round-trips identically and distinguishes format mismatches from `blake3` corruption.
    /// Seam: [`GenerationManifest::to_bytes`] and [`GenerationManifest::decode_classified`].
    /// Oracle: `blake3` footer verification and schema version check.
    /// Fault: silent acceptance of corrupt bytes or misclassifying version mismatch as digest corruption.
    /// Probe: flipping any byte in payload yields `CorruptDigest`; changing `format_version` yields `FormatMismatch`.
    #[test]
    fn manifest_binary_round_trip_and_classified_failures() {
        let log = SealedReadLog::from_entries(&[DepReadEntry {
            kind: DepReadKind::SourceFile,
            key: "$WORKSPACE/src/lib.rs",
            value_hash: Some(SnapshotHash::hash_bytes(b"fn a() {}")),
        }])
        .unwrap();

        let mut manifest = GenerationManifest {
            format_version: MANIFEST_FORMAT_VERSION,
            tool_version: "crabinary-0.1.0-rustc-1.100.1".to_owned(),
            k1: SnapshotHash::hash_bytes(b"k1"),
            unit_id: UnitId(SnapshotHash::hash_bytes(b"unit")),
            config_id: ConfigId(SnapshotHash::hash_bytes(b"cfg")),
            codegen_path: CodegenPath::DevPolicy {
                version: DevPolicyVersion::V1,
                passes: PassMask::ALL,
            },
            read_log: log,
            i09: I09Summary::default(),
            i10: I10Summary::default(),
            predecessor_generations: vec![SnapshotHash::hash_bytes(b"pred-1")],
            artifacts: vec![StoredArtifactEntry {
                kind: ArtifactKind::Rmeta,
                logical_path: "$TARGET/debug/deps/libfoo.rmeta".to_owned(),
                blob_digest: SnapshotHash::hash_bytes(b"rmeta-bytes"),
                byte_len: 11,
                mandatory: true,
                optional_omitted: false,
            }],
            completion_ok: true,
        };

        let bytes = manifest.to_bytes().unwrap();
        let view = ManifestHeader::parse(&bytes).unwrap().decode().unwrap();
        let read = view.read_log.iter().next().unwrap();
        let artifact = view.artifacts().next().unwrap();
        assert_eq!(read, manifest.read_log.iter().next().unwrap());
        assert_eq!(artifact.logical_path, manifest.artifacts[0].logical_path);
        assert_eq!(
            view.predecessors,
            &[*manifest.predecessor_generations[0].as_bytes()]
        );
        for field in [
            view.tool_version.as_bytes(),
            view.read_log.as_bytes(),
            read.key.as_bytes(),
            view.predecessors.as_flattened(),
            artifact.logical_path.as_bytes(),
        ] {
            assert!(bytes.subslice_range(field).is_some());
        }
        let decoded = GenerationManifest::decode(&bytes).unwrap();
        assert_eq!(decoded, manifest);

        let mut bitflip = bytes.clone();
        bitflip[15] ^= 0x01;
        assert!(matches!(
            GenerationManifest::decode_classified(&bitflip),
            Err((
                RejectionReason::CorruptDigest,
                CrabinaryError::CacheCorrupt { .. }
            ))
        ));

        manifest.format_version = 99;
        let wrong_ver_bytes = manifest.to_bytes().unwrap();
        assert!(matches!(
            GenerationManifest::decode_classified(&wrong_ver_bytes),
            Err((
                RejectionReason::FormatMismatch,
                CrabinaryError::CacheCorrupt { .. }
            ))
        ));
    }

    #[test]
    fn generated_file_symlinks_cannot_silently_disappear_from_tree_identity() {
        let dir = std::env::temp_dir().join(format!("crabinary-tree-link-{}", std::process::id()));
        fs::create_dir_all(&dir).unwrap();
        let before = hash_dir_tree(&dir).unwrap();
        std::os::unix::fs::symlink("not-yet-created", dir.join("generated")).unwrap();
        assert_ne!(hash_dir_tree(&dir).ok(), Some(before));
        fs::remove_dir_all(dir).unwrap();
    }

    #[test]
    fn literal_and_path_like_environment_values_cannot_alias() {
        let workspace_root = Path::new("/project");
        let target_dir = Path::new("/project/target");
        let input = K1Input {
            tool_version: "rustc",
            unit_id: UnitId(SnapshotHash::ZERO),
            config_id: ConfigId(SnapshotHash::ZERO),
            codegen_path: CodegenPath::DevPolicy {
                version: DevPolicyVersion::V1,
                passes: PassMask::ALL,
            },
            workspace_root,
            target_dir,
            crate_root: Path::new("/project/src/lib.rs"),
            out_dir_hash: SnapshotHash::ZERO,
            rustc_args: &[],
            env_pairs: &[("VALUE", "/project/source")],
            upstream: &[],
        };
        let literal = K1Input {
            env_pairs: &[("VALUE", "$WORKSPACE/source")],
            ..input
        };
        assert_ne!(compute_k1(&input), compute_k1(&literal));
    }

    /// Property: `hash_dir_tree` is deterministic across identical trees, distinguishes file edits, and handles missing dirs.
    /// Seam: [`hash_dir_tree`].
    /// Oracle: BLAKE3 determinism over sorted relative file paths.
    /// Fault: OS directory iteration order leaking into `OUT_DIR` hash.
    /// Probe: editing any nested file changes the tree digest.
    #[test]
    fn hash_dir_tree_determinism_and_error_cases() {
        let base = std::env::temp_dir().join(format!("crabinary-tree-test-{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let missing_hash = hash_dir_tree(&base).unwrap();
        assert_eq!(missing_hash, hash_dir_tree(&base.join("absent")).unwrap());

        fs::create_dir_all(base.join("sub")).unwrap();
        fs::write(base.join("a.txt"), b"alpha").unwrap();
        fs::write(base.join("sub/b.txt"), b"beta").unwrap();
        let h1 = hash_dir_tree(&base).unwrap();
        assert_ne!(h1, missing_hash);

        fs::write(base.join("sub/b.txt"), b"gamma").unwrap();
        let h2 = hash_dir_tree(&base).unwrap();
        assert_ne!(h1, h2);

        assert!(matches!(
            hash_dir_tree(&base.join("a.txt")),
            Err(CrabinaryError::InvalidInput { .. })
        ));
        let _ = fs::remove_dir_all(&base);
    }
}
