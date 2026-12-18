//! Native outputs belong to one invocation; old files can only supply verified reuse evidence.

extern crate rustc_codegen_ssa;
extern crate rustc_target;

use std::any::Any;
use std::cell::Cell;
use std::collections::HashMap;
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crabinary::adapter::{
    ArtifactKind, CompileUnitRequest, I09Summary, I10Summary, ProducedArtifact, RepackEvidence,
    SnapshotHash,
};
use crabinary::error::CrabinaryError;
use rustc_interface::{Linker, interface::Compiler};
use rustc_metadata::EncodedMetadata;
use rustc_middle::dep_graph::WorkProductMap;
use rustc_middle::ty::TyCtxt;
use rustc_session::config::{DebugInfo, OutputFilenames};
use rustc_session::{IncrCompSession, Session};

use self::rustc_codegen_ssa::traits::CodegenBackend;
use self::rustc_codegen_ssa::{CompiledModules, CrateInfo};
use self::rustc_target::spec::SplitDebuginfo;

use crate::svh::{CRATE_HASH_LEN, patch_rlib_svh, patch_rmeta_svh, read_rlib_svh, read_rmeta_svh};

type Identity = (u64, u64, i64, i64, u64);
type UnitFiles = HashMap<PathBuf, (ArtifactKind, Identity)>;
type CompanionDigests = HashMap<String, (ArtifactKind, SnapshotHash, u64)>;

pub(crate) struct Outputs {
    stem: String,
    before: UnitFiles,
    required_dwo: Option<UnitFiles>,
    prior: Option<Prior>,
}

/// Rustc's `Linker` owns the final, post-LTO modules. Observe their identities at
/// the handoff to the real linker, before it can move or replace a companion.
struct SplitDebugLink<'a> {
    backend: &'a dyn CodegenBackend,
    required: Cell<Option<Result<UnitFiles, CrabinaryError>>>,
}

impl CodegenBackend for SplitDebugLink<'_> {
    fn name(&self) -> &'static str {
        self.backend.name()
    }

    fn target_cpu(&self, sess: &Session) -> String {
        self.backend.target_cpu(sess)
    }

    fn codegen_crate(&self, tcx: TyCtxt<'_>) -> Box<dyn Any> {
        self.backend.codegen_crate(tcx)
    }

    fn join_codegen(
        &self,
        ongoing: Box<dyn Any>,
        sess: &Session,
        incremental: Option<&IncrCompSession>,
        outputs: &OutputFilenames,
        info: &CrateInfo,
    ) -> (CompiledModules, WorkProductMap) {
        self.backend
            .join_codegen(ongoing, sess, incremental, outputs, info)
    }

    fn print_pass_timings(&self) {
        self.backend.print_pass_timings();
    }

    fn print_statistics(&self) {
        self.backend.print_statistics();
    }

    fn print_statistics_json(&self) -> String {
        self.backend.print_statistics_json()
    }

    fn link(
        &self,
        sess: &Session,
        modules: CompiledModules,
        info: CrateInfo,
        metadata: EncodedMetadata,
        outputs: &OutputFilenames,
    ) {
        let retained = modules.modules.iter().chain(
            modules
                .allocator_module
                .iter()
                .filter(|_| sess.opts.cg.save_temps),
        );
        let required = retained
            .filter_map(|m| m.dwarf_object.as_ref())
            .map(|path| {
                let meta = fs::symlink_metadata(path)
                    .map_err(|err| CrabinaryError::io_path("stat split debug output", path, err))?;
                Ok((path.clone(), (ArtifactKind::Dwo, identity(&meta))))
            })
            .collect();
        self.required.set(Some(required));
        self.backend.link(sess, modules, info, metadata, outputs);
    }
}

enum Prior {
    Leased(UnitFiles),
    InPlace {
        saved: Vec<ProducedArtifact>,
        companions: CompanionDigests,
        svh: [u8; CRATE_HASH_LEN],
    },
}

impl Prior {
    fn capture(req: &CompileUnitRequest<'_>, stem: &str, before: &UnitFiles) -> Option<Self> {
        let dir = Path::new(req.repack_svh?.prior_dir);
        if !req.emit_kind.split(',').any(|kind| kind == "link") {
            return None;
        }
        let old = fs::metadata(dir).ok()?;
        let out = fs::metadata(req.out_dir).ok()?;
        if (old.dev(), old.ino()) != (out.dev(), out.ino()) {
            return Some(Self::Leased(unit_files(dir, stem).ok()?));
        }

        let metadata = req.emit_kind.split(',').any(|kind| kind == "metadata");
        let saved = before
            .iter()
            .filter(|(_, (kind, _))| {
                *kind == ArtifactKind::Rlib || (metadata && *kind == ArtifactKind::Rmeta)
            })
            .map(|(path, (kind, _))| artifact(path, *kind))
            .collect::<Result<Vec<_>, _>>()
            .ok()?;
        let svh = snapshot_svh(&saved, before)?;
        Some(Self::InPlace {
            saved,
            companions: capture_companions(before),
            svh,
        })
    }

    fn required(
        self,
        dir: &Path,
        emitted: &[ProducedArtifact],
    ) -> Option<(Vec<ProducedArtifact>, [u8; CRATE_HASH_LEN])> {
        let required = emitted.iter().filter(|art| art.mandatory);
        match self {
            Self::Leased(before) => {
                let mut prior = Vec::with_capacity(emitted.len());
                for art in required {
                    let path = dir.join(Path::new(&art.path).file_name()?);
                    if !unchanged(&before, &path, art.kind) {
                        return None;
                    }
                    prior.push(artifact(&path, art.kind).ok()?);
                }
                let svh = snapshot_svh(&prior, &before)?;
                Some((prior, svh))
            }
            Self::InPlace {
                mut saved,
                mut companions,
                svh,
            } => {
                let mut prior = Vec::with_capacity(emitted.len());
                for art in required {
                    if let Some(i) = saved
                        .iter()
                        .position(|a| a.path == art.path && a.kind == art.kind)
                    {
                        prior.push(saved.swap_remove(i));
                        continue;
                    }
                    let (path, (kind, digest, byte_len)) = companions.remove_entry(&art.path)?;
                    if kind != art.kind {
                        return None;
                    }
                    prior.push(ProducedArtifact {
                        kind,
                        path,
                        digest,
                        byte_len,
                        mandatory: true,
                    });
                }
                Some((prior, svh))
            }
        }
    }
}

fn capture_companions(before: &UnitFiles) -> CompanionDigests {
    before
        .iter()
        .filter(|(_, (kind, _))| {
            matches!(
                kind,
                ArtifactKind::Dwo | ArtifactKind::Object | ArtifactKind::Other
            )
        })
        .filter_map(|(path, (kind, stamp))| {
            let mut file = File::open(path).ok()?;
            if identity(&file.metadata().ok()?) != *stamp {
                return None;
            }
            let (digest, byte_len) = digest_file(&mut file, path).ok()?;
            if identity(&file.metadata().ok()?) != *stamp || !unchanged(before, path, *kind) {
                return None;
            }
            Some((path.to_str()?.to_owned(), (*kind, digest, byte_len)))
        })
        .collect()
}

impl Outputs {
    pub(crate) fn begin(
        req: &CompileUnitRequest<'_>,
        extra_filename: &str,
    ) -> Result<Self, CrabinaryError> {
        let stem = format!("{}{extra_filename}", req.crate_name);
        let before = unit_files(Path::new(req.out_dir), &stem)?;
        let prior = Prior::capture(req, &stem, &before);
        Ok(Self {
            stem,
            before,
            required_dwo: None,
            prior,
        })
    }

    pub(crate) fn link(
        &mut self,
        linker: Linker,
        compiler: &Compiler,
        incremental: Option<IncrCompSession>,
    ) -> Result<(), CrabinaryError> {
        let sess = &compiler.sess;
        let backend = &*compiler.codegen_backend;
        if !sess.opts.output_types.should_link()
            || sess.opts.debuginfo == DebugInfo::None
            || sess.split_debuginfo() != SplitDebuginfo::Unpacked
        {
            linker.link(sess, incremental, backend);
            return Ok(());
        }
        let observer = SplitDebugLink {
            backend,
            required: Cell::new(None),
        };
        linker.link(sess, incremental, &observer);
        let required =
            observer
                .required
                .into_inner()
                .ok_or_else(|| CrabinaryError::InvalidInput {
                    context: "native outputs",
                    detail: "missing split debug link evidence".to_owned(),
                })?;
        self.required_dwo = Some(required?);
        Ok(())
    }

    fn fresh_artifacts(&mut self, dir: &Path) -> Result<Vec<ProducedArtifact>, CrabinaryError> {
        let files = unit_files(dir, &self.stem)?;
        if let Some(required) = &self.required_dwo {
            for (path, file) in required {
                let intact = files.get(path).map_or_else(
                    || unchanged(required, path, ArtifactKind::Dwo),
                    |current| current == file,
                );
                if !intact || self.before.get(path) == Some(file) {
                    return Err(CrabinaryError::InvalidInput {
                        context: "native outputs",
                        detail: format!(
                            "missing or changed fresh split debug output {}",
                            path.display()
                        ),
                    });
                }
            }
        }
        let required = self.required_dwo.take();
        let scan_dwo = required.is_none();
        let fresh = files.into_iter().filter_map(|(path, file)| {
            (self.before.get(&path) != Some(&file) && (file.0 != ArtifactKind::Dwo || scan_dwo))
                .then_some((path, file.0))
        });
        let companions = required
            .into_iter()
            .flat_map(HashMap::into_keys)
            .map(|path| (path, ArtifactKind::Dwo));
        artifacts(fresh.chain(companions))
    }

    pub(crate) fn finish(
        mut self,
        req: &CompileUnitRequest<'_>,
        i09: &I09Summary,
        i10: &mut I10Summary,
    ) -> Result<(Vec<ProducedArtifact>, bool), CrabinaryError> {
        let mut emitted = self.fresh_artifacts(Path::new(req.out_dir))?;
        verify_requested(req.emit_kind, &emitted)?;
        i10.companions_hash = companion_contract(&emitted);
        let (Some(proof), Some(snapshot)) = (req.repack_svh, self.prior) else {
            return Ok((emitted, false));
        };
        let Some((prior, svh)) = snapshot.required(Path::new(proof.prior_dir), &emitted) else {
            return Ok((emitted, false));
        };
        if RepackEvidence::from_verified(
            proof.prior_dir,
            (req.unit_id, req.config_id, req.codegen_path),
            (i09, i10),
            &prior,
        ) != Some(proof)
            || library_svh(&emitted).is_none()
        {
            return Ok((emitted, false));
        }
        for art in &mut emitted {
            let path = Path::new(&art.path);
            match art.kind {
                ArtifactKind::Rlib => patch_rlib_svh(path, svh)?,
                ArtifactKind::Rmeta => patch_rmeta_svh(path, svh)?,
                _ => continue,
            }
            (art.digest, art.byte_len) = digest(path)?;
        }
        if library_svh(&emitted) != Some(svh) {
            return Err(CrabinaryError::InvalidInput {
                context: "native outputs",
                detail: "repacked library metadata does not agree".to_owned(),
            });
        }
        Ok((emitted, true))
    }
}

/// Compare the identities required by newly generated objects. `RepackEvidence` separately binds the exact prior bytes; fresh DWARF contains the current output directory.
fn companion_contract(emitted: &[ProducedArtifact]) -> SnapshotHash {
    let mut hasher = blake3::Hasher::new();
    for art in emitted.iter().filter(|a| a.mandatory) {
        let name = Path::new(&art.path)
            .file_name()
            .unwrap_or_default()
            .as_encoded_bytes();
        hasher.update(&[art.kind as u8]);
        hasher.update(&(name.len() as u64).to_le_bytes());
        hasher.update(name);
    }
    SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
}

fn unchanged(before: &UnitFiles, path: &Path, kind: ArtifactKind) -> bool {
    before.get(path).is_some_and(|&(original, stamp)| {
        original == kind
            && fs::symlink_metadata(path)
                .is_ok_and(|meta| meta.is_file() && identity(&meta) == stamp)
    })
}

fn snapshot_svh(outputs: &[ProducedArtifact], before: &UnitFiles) -> Option<[u8; CRATE_HASH_LEN]> {
    let svh = library_svh(outputs)?;
    outputs
        .iter()
        .all(|art| unchanged(before, Path::new(&art.path), art.kind))
        .then_some(svh)
}

fn library_svh(outputs: &[ProducedArtifact]) -> Option<[u8; CRATE_HASH_LEN]> {
    let mut libraries = outputs.iter().filter(|a| a.kind == ArtifactKind::Rlib);
    let library = libraries.next()?;
    if libraries.next().is_some() {
        return None;
    }
    let hash = read_rlib_svh(Path::new(&library.path)).ok()?;
    for art in outputs.iter().filter(|a| a.kind == ArtifactKind::Rmeta) {
        if read_rmeta_svh(Path::new(&art.path)).ok()? != hash {
            return None;
        }
    }
    Some(hash)
}

fn verify_requested(emit: &str, files: &[ProducedArtifact]) -> Result<(), CrabinaryError> {
    for kind in emit.split(',') {
        let found = files.iter().any(|art| {
            let ext = Path::new(&art.path).extension().and_then(|e| e.to_str());
            match kind {
                "metadata" => art.kind == ArtifactKind::Rmeta,
                "link" => {
                    matches!(art.kind, ArtifactKind::Executable | ArtifactKind::Rlib)
                        || matches!(ext, Some("so" | "a"))
                }
                "obj" => art.kind == ArtifactKind::Object,
                "dep-info" => art.kind == ArtifactKind::DepInfo,
                "mir" => ext == Some("mir"),
                "llvm-ir" => ext == Some("ll"),
                "llvm-bc" => ext == Some("bc"),
                "asm" => ext == Some("s"),
                _ => false,
            }
        });
        if !found {
            return Err(CrabinaryError::InvalidInput {
                context: "native outputs",
                detail: format!("missing fresh --emit={kind} output"),
            });
        }
    }
    Ok(())
}

fn output_kind(file: &str, stem: &str, base: &str) -> Option<ArtifactKind> {
    match file
        .strip_prefix("lib")
        .and_then(|name| name.strip_prefix(stem))
    {
        Some(".rmeta") => return Some(ArtifactKind::Rmeta),
        Some(".rlib") => return Some(ArtifactKind::Rlib),
        Some(".so" | ".a") => return Some(ArtifactKind::Other),
        _ => {}
    }
    let suffix = file.strip_prefix(base)?;
    if suffix.is_empty() {
        return Some(ArtifactKind::Executable);
    }
    let extension = suffix.strip_prefix('.')?;
    let cgu = extension.rsplit_once(".rcgu.");
    match cgu.map_or(extension, |(_, ext)| ext) {
        "o" => Some(ArtifactKind::Object),
        "dwo" => Some(ArtifactKind::Dwo),
        "d" => Some(ArtifactKind::DepInfo),
        "mir" | "ll" | "bc" | "s" | "dwp" => Some(ArtifactKind::Other),
        _ => None,
    }
}

fn identity(meta: &fs::Metadata) -> Identity {
    (
        meta.dev(),
        meta.ino(),
        meta.ctime(),
        meta.ctime_nsec(),
        meta.len(),
    )
}

fn unit_files(dir: &Path, stem: &str) -> Result<UnitFiles, CrabinaryError> {
    let base = stem.rsplit_once('.').map_or(stem, |(base, _)| base);
    let mut files = HashMap::new();
    let entries = fs::read_dir(dir)
        .map_err(|err| CrabinaryError::io_path("list native outputs", dir, err))?;
    for item in entries {
        let item = item.map_err(|err| CrabinaryError::io_path("read output entry", dir, err))?;
        let path = item.path();
        let Some(file) = path.file_name().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(kind) = output_kind(file, stem, base) else {
            continue;
        };
        let meta = item
            .metadata()
            .map_err(|err| CrabinaryError::io_path("stat output", &path, err))?;
        if meta.is_file() {
            files.insert(path, (kind, identity(&meta)));
        }
    }
    Ok(files)
}

fn digest(path: &Path) -> Result<(SnapshotHash, u64), CrabinaryError> {
    let mut file =
        File::open(path).map_err(|err| CrabinaryError::io_path("open output", path, err))?;
    digest_file(&mut file, path)
}

fn digest_file(file: &mut File, path: &Path) -> Result<(SnapshotHash, u64), CrabinaryError> {
    let mut hasher = blake3::Hasher::new();
    let len = io::copy(file, &mut hasher)
        .map_err(|err| CrabinaryError::io_path("hash output", path, err))?;
    Ok((SnapshotHash::from_bytes(*hasher.finalize().as_bytes()), len))
}

fn artifact(path: &Path, kind: ArtifactKind) -> Result<ProducedArtifact, CrabinaryError> {
    let (digest, byte_len) = digest(path)?;
    Ok(ProducedArtifact {
        kind,
        path: path.display().to_string(),
        digest,
        byte_len,
        mandatory: kind != ArtifactKind::DepInfo,
    })
}

fn artifacts(
    paths: impl Iterator<Item = (PathBuf, ArtifactKind)>,
) -> Result<Vec<ProducedArtifact>, CrabinaryError> {
    let mut outputs = Vec::new();
    for (path, kind) in paths {
        outputs.push(artifact(&path, kind)?);
    }
    outputs.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(outputs)
}

#[cfg(test)]
mod tests {
    use crabinary::adapter::{CodegenPath, FallbackReason};
    use crabinary::wire::StrListView;

    use super::*;
    use crate::tests::{TempTestDir, config_id, saved_disk, unit_id};

    #[test]
    fn capture_skips_only_the_replaced_companion() -> Result<(), CrabinaryError> {
        let dir = TempTestDir::new("companion-identity");
        let debug = dir.write("probe.unit.rcgu.dwo", "debug");
        let object = dir.write("probe.unit.rcgu.o", "code");
        let before = unit_files(dir.path(), "probe")?;
        let replacement = dir.write("replacement", "code");
        fs::rename(replacement, &object)
            .map_err(|err| CrabinaryError::io_path("replace object", &object, err))?;

        assert_eq!(
            capture_companions(&before),
            HashMap::from([(
                debug.display().to_string(),
                (ArtifactKind::Dwo, SnapshotHash::hash_bytes(b"debug"), 5),
            )])
        );
        Ok(())
    }

    #[test]
    fn fresh_cgu_notes_are_not_mandatory_outputs() -> Result<(), CrabinaryError> {
        let dir = TempTestDir::new("output-membership");
        let out_dir = dir.path().display().to_string();
        let req = CompileUnitRequest {
            unit_id: unit_id(1),
            config_id: config_id(1),
            snapshot: saved_disk(1),
            codegen_path: CodegenPath::Reference(FallbackReason::PolicyDisabled),
            crate_name: "probe",
            crate_root: "lib.rs",
            out_dir: &out_dir,
            emit_kind: "obj",
            sysroot: None,
            rustc_args: StrListView::EMPTY,
            env_pairs: StrListView::EMPTY,
            extern_rlibs: StrListView::EMPTY,
            repack_svh: None,
            dev_queries: None,
            check_only: false,
        };
        dir.write("probe_v2.old.rcgu.dwo", "stale");
        let capture = Outputs::begin(&req, "_v2")?;
        dir.write("probe_v2.notes.rcgu.txt", "not a compiler output");
        let object = dir.write("probe_v2.unit.rcgu.o", "code");
        let debug = dir.write("probe_v2.unit.rcgu.dwo", "debug");
        let (files, _) =
            capture.finish(&req, &I09Summary::default(), &mut I10Summary::default())?;
        let actual: Vec<_> = files
            .iter()
            .map(|a| (Path::new(&a.path), a.kind, a.mandatory))
            .collect();
        assert_eq!(
            actual,
            [
                (debug.as_path(), ArtifactKind::Dwo, true),
                (object.as_path(), ArtifactKind::Object, true),
            ]
        );
        Ok(())
    }
}
