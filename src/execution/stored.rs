use super::policy::AdmittedPolicy;
use super::projection::{ProjectionKey, SymbolProjection, archive_object};
use super::{CrabinaryError, Result, invalid, io, text};
use crate::adapter::{
    ArtifactKind, CodegenPath, DepReadEntry, DepReadKind, I09Summary, I10Summary, ProducedArtifact,
    RepackEvidence, SealedReadLog, SnapshotHash,
};
use crate::cache::{
    CachePublishStatus, ComparisonLease, DepReadResolver, GenerationLease, GenerationManifest,
    GenerationRequest, GenerationStore, MANIFEST_FORMAT_VERSION, OrderedValidationOutcome,
    PublishOutcome, StoredArtifactEntry, hash_dir_tree, remap_from_logical, remap_to_logical,
    validate_ordered,
};
use crate::plan::PlannedUnit;
use std::cell::RefCell;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self as stdio, Read, Write};
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};

pub(super) const TOOL: &str = "crabinary-rustc-1-100.1:execution-2";
pub(super) type Environment = BTreeMap<String, String>;

pub(super) fn digest(path: &Path) -> Result<SnapshotHash> {
    let mut h = blake3::Hasher::new();
    let file = File::open(path).map_err(|e| CrabinaryError::io_path("open dependency", path, e))?;
    h.update_reader(file).map_err(io)?;
    Ok(SnapshotHash::from_bytes(*h.finalize().as_bytes()))
}

pub(super) struct Validation<'a> {
    pub root: &'a Path,
    pub target: &'a Path,
    pub final_target: &'a Path,
    pub env: &'a Environment,
    pub interfaces: &'a BTreeMap<PathBuf, SnapshotHash>,
}

impl DepReadResolver for Validation<'_> {
    fn resolve(&mut self, entry: &DepReadEntry<'_>) -> Option<Option<SnapshotHash>> {
        let path = remap_from_logical(entry.key, self.root, self.target);
        match entry.kind {
            DepReadKind::EnvVar | DepReadKind::AbsentEnvVar
                if AdmittedPolicy::is_environment_control(entry.key) =>
            {
                Some(None)
            }
            DepReadKind::EnvVar | DepReadKind::AbsentEnvVar => Some(
                self.env
                    .get(entry.key)
                    .map(|v| SnapshotHash::hash_bytes(v.as_bytes()))
                    .or_else(|| {
                        std::env::var_os(entry.key)
                            .map(|v| SnapshotHash::hash_bytes(v.as_encoded_bytes()))
                    }),
            ),
            DepReadKind::AbsentFile | DepReadKind::SourceFile | DepReadKind::IncludedFile => {
                match path.try_exists() {
                    Ok(false) => Some(None),
                    Ok(true) if path.is_dir() => Some(Some(hash_dir_tree(&path).ok()?)),
                    Ok(true) => Some(Some(digest(&path).ok()?)),
                    Err(_) => None,
                }
            }
            DepReadKind::BuildScriptOutput => path.is_dir().then(|| hash_dir_tree(&path).ok()),
            DepReadKind::DirectoryEntry => Some(Some(
                package_hash(&path, &[self.target, self.final_target]).ok()?,
            )),
            DepReadKind::UpstreamExtern => Some(Some(
                self.interfaces
                    .get(&path)
                    .copied()
                    .or_else(|| digest(&path).ok())?,
            )),
            _ => None,
        }
    }
}

fn package_hash(dir: &Path, exclude: &[&Path]) -> Result<SnapshotHash> {
    let mut files = Vec::new();
    super::inputs::walk(dir, exclude, &mut files)?;
    files.sort_unstable();
    let mut hash = blake3::Hasher::new();
    for file in files {
        hash.update(file.as_os_str().as_encoded_bytes())
            .update(&[0])
            .update(digest(&file)?.as_bytes());
    }
    Ok(SnapshotHash::from_bytes(*hash.finalize().as_bytes()))
}

struct Resolved {
    kind: DepReadKind,
    key: String,
    value: Option<SnapshotHash>,
}

struct Recording<'r, R: ?Sized> {
    inner: &'r mut R,
    seen: &'r RefCell<Vec<Resolved>>,
}

impl<R: DepReadResolver + ?Sized> DepReadResolver for Recording<'_, R> {
    fn resolve(&mut self, entry: &DepReadEntry<'_>) -> Option<Option<SnapshotHash>> {
        let value = self.inner.resolve(entry)?;
        self.seen.borrow_mut().push(Resolved {
            kind: entry.kind,
            key: entry.key.to_owned(),
            value,
        });
        Some(value)
    }
}

struct Replay<'r, R: ?Sized> {
    resolved: &'r [Resolved],
    fallback: &'r mut R,
}

impl<R: DepReadResolver + ?Sized> DepReadResolver for Replay<'_, R> {
    fn resolve(&mut self, entry: &DepReadEntry<'_>) -> Option<Option<SnapshotHash>> {
        if let Some(r) = self
            .resolved
            .iter()
            .find(|r| r.kind == entry.kind && r.key == entry.key)
        {
            return Some(r.value);
        }
        self.fallback.resolve(entry)
    }
}

#[cfg(test)]
thread_local! {
    pub(super) static AFTER_COMMIT: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

#[cfg(test)]
fn after_commit_hook() {
    let hook = AFTER_COMMIT.with(|slot| slot.borrow_mut().take());
    if let Some(hook) = hook {
        hook();
    }
}

impl Validation<'_> {
    pub fn compiler_log(&self, log: &SealedReadLog) -> Result<Option<SealedReadLog>> {
        let mut bytes = Vec::new();
        for entry in log {
            match entry.kind {
                DepReadKind::Unordered => return Ok(None),
                DepReadKind::SourcePosition => {}
                DepReadKind::EnvVar | DepReadKind::AbsentEnvVar => {
                    SealedReadLog::append_entry(&mut bytes, &entry)?;
                }
                _ => {
                    let path = Path::new(entry.key);
                    let key = remap_to_logical(path, self.root, self.target);
                    let value_hash = if entry.kind == DepReadKind::UpstreamExtern
                        && let Some(interface) = self.interfaces.get(path)
                    {
                        if Some(digest(path)?) != entry.value_hash {
                            return Err(invalid("extern changed while compiling"));
                        }
                        Some(*interface)
                    } else {
                        entry.value_hash
                    };
                    SealedReadLog::append_entry(
                        &mut bytes,
                        &DepReadEntry {
                            kind: entry.kind,
                            key: &key,
                            value_hash,
                        },
                    )?;
                }
            }
        }
        Ok(Some(SealedReadLog::seal(bytes)?))
    }

    pub fn publish(
        &mut self,
        store: &GenerationStore,
        request: GenerationRequest<'_>,
        log: SealedReadLog,
        summaries: &(I09Summary, I10Summary),
        files: &[(ArtifactKind, PathBuf)],
        messages: &mut impl Write,
    ) -> Result<Option<GenerationLease>> {
        let mut staged = store.begin_stage(request)?;
        let mut artifacts = Vec::new();
        for (kind, path) in files {
            let (blob_digest, byte_len) = staged.stage_artifact_file(*kind, path)?;
            artifacts.push(StoredArtifactEntry {
                kind: *kind,
                logical_path: remap_to_logical(path, self.root, self.target),
                blob_digest,
                byte_len,
                mandatory: true,
                optional_omitted: false,
            });
        }
        let manifest = GenerationManifest {
            format_version: MANIFEST_FORMAT_VERSION,
            tool_version: TOOL.to_owned(),
            k1: request.k1,
            unit_id: request.unit_id,
            config_id: request.config_id,
            codegen_path: request.codegen_path,
            read_log: log,
            i09: summaries.0,
            i10: summaries.1,
            predecessor_generations: request
                .predecessors
                .iter()
                .map(|lease| lease.gen_key())
                .collect(),
            artifacts,
            completion_ok: true,
        };
        let seen = RefCell::new(Vec::new());
        match staged.commit_or_degrade(&manifest, true, || {
            Ok(matches!(
                validate_ordered(
                    &manifest.read_log,
                    &mut Recording {
                        inner: &mut *self,
                        seen: &seen,
                    }
                ),
                OrderedValidationOutcome::AllMatched { .. }
            ))
        })? {
            CachePublishStatus::DegradedWarning { warning } => {
                writeln!(messages, "crabinary: {warning}").map_err(io)?;
                Ok(None)
            }
            CachePublishStatus::Cached(PublishOutcome::InputMutatedNotPublished) => {
                Err(invalid("inputs changed during publication"))
            }
            CachePublishStatus::Cached(_) => {
                #[cfg(test)]
                after_commit_hook();
                let resolved = seen.into_inner();
                let lease = store
                    .lookup_k1(
                        request,
                        &mut Replay {
                            resolved: &resolved,
                            fallback: &mut *self,
                        },
                    )?
                    .outcome
                    .into_stored()
                    .ok_or_else(|| invalid("published inputs changed"))?;
                self.materialize(&lease)?;
                Ok(Some(lease))
            }
        }
    }

    pub fn materialize(&self, lease: &GenerationLease) -> Result<()> {
        for entry in &lease.manifest().artifacts {
            if entry.optional_omitted {
                continue;
            }
            let dst = remap_from_logical(&entry.logical_path, self.root, self.target);
            lease.materialize_blob(entry, &dst)?;
        }
        Ok(())
    }
}

pub(super) fn pending_path(
    store: &GenerationStore,
    manifest: &GenerationManifest,
    identity: SnapshotHash,
) -> PathBuf {
    let mut hash = blake3::Hasher::new();
    hash.update(manifest.generation_key().as_bytes());
    hash.update(manifest.deterministic_outputs_digest().as_bytes());
    hash.update(identity.as_bytes());
    store
        .root()
        .join(format!("projection-{}.pending", hash.finalize()))
}

pub(super) fn defer_projection(
    store: &GenerationStore,
    manifest: &GenerationManifest,
    projection: &SymbolProjection,
) -> Result<()> {
    let path = pending_path(store, manifest, projection.key_digest());
    super::policy::atomic_save(&path, projection.as_bytes())
}

pub(super) fn pending_projection(
    store: &GenerationStore,
    manifest: &GenerationManifest,
    key: &ProjectionKey,
) -> Result<Option<SymbolProjection>> {
    let path = pending_path(store, manifest, key.digest());
    let flags = rustix::fs::OFlags::NOFOLLOW | rustix::fs::OFlags::NONBLOCK;
    let mut file = match File::options()
        .read(true)
        .custom_flags(flags.bits().cast_signed())
        .open(&path)
    {
        Ok(file) => file,
        Err(error) if error.kind() == stdio::ErrorKind::NotFound => return Ok(None),
        Err(error) => {
            return Err(CrabinaryError::io_path(
                "open pending projection",
                path,
                error,
            ));
        }
    };
    if !file.metadata().map_err(io)?.is_file() {
        return Err(invalid("pending projection is not a regular file"));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes).map_err(io)?;
    Ok(SymbolProjection::consume(bytes, key).ok())
}

pub(super) fn retire_projection(
    store: &GenerationStore,
    manifest: &GenerationManifest,
    identity: SnapshotHash,
) -> Result<()> {
    let path = pending_path(store, manifest, identity);
    match fs::remove_file(&path) {
        Ok(()) => File::open(store.root())
            .and_then(|dir| dir.sync_all())
            .map_err(io),
        Err(error) if error.kind() == stdio::ErrorKind::NotFound => Ok(()),
        Err(error) => Err(CrabinaryError::io_path(
            "retire pending projection",
            path,
            error,
        )),
    }
}

pub(super) fn comparison<'a>(
    lease: &'a ComparisonLease,
    unit: &PlannedUnit,
    prior: &'a Path,
) -> Result<Option<RepackEvidence<'a>>> {
    let m = lease.manifest();
    if !matches!(m.codegen_path, CodegenPath::DevPolicy { .. })
        || !m.artifacts.iter().any(|e| e.kind == ArtifactKind::Rlib)
    {
        return Ok(None);
    }
    if prior.exists() {
        fs::remove_dir_all(prior).map_err(io)?;
    }
    fs::create_dir_all(prior).map_err(io)?;
    let mut artifacts = Vec::new();
    for entry in &m.artifacts {
        if entry.optional_omitted {
            continue;
        }
        let name = Path::new(&entry.logical_path)
            .file_name()
            .ok_or_else(|| invalid("missing comparison artifact name"))?;
        let path = prior.join(name);
        let mut file = lease.open_artifact(entry)?;
        if archive_object(entry) {
            continue;
        }
        if name == "interface" {
            let mut identity = [0; 32];
            file.read_exact(&mut identity).map_err(io)?;
            fs::write(path, identity).map_err(io)?;
        } else if entry.kind != ArtifactKind::Other {
            stdio::copy(&mut file, &mut File::create(&path).map_err(io)?).map_err(io)?;
            artifacts.push(ProducedArtifact {
                kind: entry.kind,
                path: text(&path)?.to_owned(),
                digest: entry.blob_digest,
                byte_len: entry.byte_len,
                mandatory: true,
            });
        }
    }
    Ok(RepackEvidence::from_verified(
        text(prior)?,
        (unit.unit_id, unit.config_id, m.codegen_path),
        (&m.i09, &m.i10),
        &artifacts,
    ))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::adapter::{ConfigId, FallbackReason, UnitId, WorkspaceTrust};
    use crate::execution::projection::{SymbolOwnership, library_objects, object_identities};
    use std::process::Command;

    #[test]
    fn storage_controls_cannot_validate_a_previously_leaked_compiler_value() {
        let mut env = Environment::new();
        for name in [
            "CRABINARY_STORAGE_POLICY",
            "CRABINARY_POLICY_LOG",
            "PROJECT_POLICY",
        ] {
            env.insert(name.to_owned(), "174".to_owned());
        }
        let mut validation = Validation {
            root: Path::new("."),
            target: Path::new("target"),
            final_target: Path::new("target"),
            env: &env,
            interfaces: &BTreeMap::new(),
        };
        let value = Some(SnapshotHash::hash_bytes(b"174"));
        for key in env.keys() {
            for kind in [DepReadKind::EnvVar, DepReadKind::AbsentEnvVar] {
                let entry = DepReadEntry {
                    kind,
                    key,
                    value_hash: if kind == DepReadKind::EnvVar {
                        value
                    } else {
                        None
                    },
                };
                let expected = if key == "PROJECT_POLICY" { value } else { None };
                assert_eq!(validation.resolve(&entry), Some(expected));
            }
        }
    }

    fn compile_library(
        root: &Path,
    ) -> Result<Vec<(ArtifactKind, PathBuf)>, Box<dyn std::error::Error>> {
        let target = root.join("target");
        fs::create_dir(&target)?;
        let source = root.join("lib.rs");
        let library = target.join("libprobe.rlib");
        fs::write(&source, "pub fn from_validated_library() -> u32 { 27 }")?;
        let status = Command::new("rustc")
            .args(["--crate-type=rlib", "--crate-name=probe", "-o"])
            .arg(&library)
            .arg(&source)
            .status()?;
        assert!(status.success());
        let mut files = vec![(ArtifactKind::Rlib, library)];
        library_objects(&mut files)?;
        Ok(files)
    }

    fn library_request(k1: SnapshotHash) -> GenerationRequest<'static> {
        GenerationRequest {
            k1,
            unit_id: UnitId(k1),
            config_id: ConfigId(k1),
            tool_version: TOOL,
            codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
            required_outputs: &[(ArtifactKind::Rlib, "$TARGET/libprobe.rlib")],
            predecessors: &[],
        }
    }

    fn publish_names(
        store: &GenerationStore,
        manifest: &GenerationManifest,
        value: &SymbolProjection,
        validation: &mut Validation<'_>,
    ) -> Result<PublishOutcome> {
        let mut next = manifest.clone();
        let mut staged = store.begin_stage(library_request(manifest.k1))?;
        next.artifacts.push(StoredArtifactEntry {
            kind: ArtifactKind::Other,
            logical_path: "$TARGET/names.projection".to_owned(),
            blob_digest: staged.stage_blob_bytes(value.as_bytes())?,
            byte_len: u64::try_from(value.as_bytes().len()).map_err(|_| invalid("bad length"))?,
            mandatory: false,
            optional_omitted: false,
        });
        staged.commit(&next, || {
            Ok(matches!(
                validate_ordered(&next.read_log, validation),
                OrderedValidationOutcome::AllMatched { .. }
            ))
        })
    }

    fn library_projection(reader: &GenerationLease) -> Result<(ProjectionKey, SymbolProjection)> {
        let manifest = reader.manifest();
        let key = ProjectionKey::new(
            TOOL,
            &WorkspaceTrust::Untrusted,
            SymbolOwnership::from_i10(&manifest.i10),
            object_identities(&manifest.artifacts),
        );
        let objects = manifest
            .artifacts
            .iter()
            .filter(|entry| entry.kind == ArtifactKind::Object)
            .map(|entry| {
                reader
                    .read_optional_artifact(entry)
                    .into_stored()
                    .ok_or_else(|| invalid("missing library object"))
            })
            .collect::<Result<Vec<_>>>()?;
        let bytes: Vec<_> = objects.iter().map(Vec::as_slice).collect();
        let value = SymbolProjection::recompute(&key, &bytes)?;
        Ok((key, value))
    }

    #[test]
    fn leased_rlib_names_survive_reader_contention_only_for_the_same_generation()
    -> std::result::Result<(), Box<dyn std::error::Error>> {
        let root = std::env::temp_dir().join(format!("crabinary-rlib-{}", std::process::id()));
        fs::create_dir(&root)?;
        let _cleanup = std::mem::DropGuard::new(&root, |path| {
            let _ = fs::remove_dir_all(path);
        });
        let files = compile_library(&root)?;
        let target = root.join("target");
        let source = root.join("lib.rs");
        let store = GenerationStore::open(root.join("cache"))?;
        let k1 = digest(&source)?;
        let request = library_request(k1);
        let mut log = Vec::new();
        SealedReadLog::append_entry(
            &mut log,
            &DepReadEntry {
                kind: DepReadKind::SourceFile,
                key: &remap_to_logical(&source, &root, &target),
                value_hash: Some(k1),
            },
        )?;
        let mut validation = Validation {
            root: &root,
            target: &target,
            final_target: &target,
            env: &Environment::new(),
            interfaces: &BTreeMap::new(),
        };
        let reader = validation
            .publish(
                &store,
                request,
                SealedReadLog::seal(log)?,
                &(I09Summary::default(), I10Summary::default()),
                &files,
                &mut Vec::new(),
            )?
            .ok_or("library not published")?;
        let manifest = reader.manifest();
        let (key, value) = library_projection(&reader)?;
        assert!(
            value
                .names()
                .iter()
                .any(|s| s.contains("from_validated_library"))
        );
        assert!(matches!(
            publish_names(&store, manifest, &value, &mut validation),
            Err(CrabinaryError::Io { source, .. }) if source.kind() == stdio::ErrorKind::WouldBlock
        ));
        defer_projection(&store, manifest, &value)?;
        let mut changed = manifest.clone();
        changed.k1 = SnapshotHash::ZERO;
        assert!(pending_projection(&store, &changed, &key)?.is_none());
        changed.k1 = k1;
        changed.artifacts[0].blob_digest = SnapshotHash::ZERO;
        assert!(pending_projection(&store, &changed, &key)?.is_none());
        drop(reader);
        let reopened = GenerationStore::open(root.join("cache"))?;
        let lease = reopened
            .lookup_k1(request, &mut validation)?
            .outcome
            .into_stored()
            .ok_or("library no longer valid")?;
        let mut recovered = pending_projection(&reopened, lease.manifest(), &key)?
            .ok_or("admitted projection lost after reader release")?;
        assert_eq!(recovered.take_names(), value.names());
        assert_eq!(recovered.as_bytes(), value.as_bytes());
        let previous = lease.manifest().clone();
        drop(lease);
        publish_names(&reopened, &previous, &recovered, &mut validation)?;
        let lease = reopened
            .lookup_k1(request, &mut validation)?
            .outcome
            .into_stored()
            .ok_or("successor not published")?;
        let entry = lease
            .manifest()
            .artifacts
            .iter()
            .find(|entry| !entry.mandatory)
            .ok_or("successor lost optional value")?;
        assert_eq!(
            lease.read_optional_artifact(entry).into_stored().as_deref(),
            Some(value.as_bytes())
        );
        retire_projection(&reopened, lease.manifest(), key.digest())?;
        assert!(pending_projection(&reopened, lease.manifest(), &key)?.is_none());
        Ok(())
    }
}
