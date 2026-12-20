//! Native outputs belong to one invocation; old files can only supply verified reuse evidence.

extern crate rustc_codegen_ssa;
extern crate rustc_target;

mod elf;

use std::any::Any;
use std::cell::Cell;
use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Seek};
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use crabinary_engine::adapter::{
    ArtifactKind, CompileUnitRequest, I09Summary, I10Summary, ProducedArtifact, RepackEvidence,
    SnapshotHash,
};
use crabinary_engine::codegen_policy::SUPPORTED_DEV_POLICY_TARGET;
use crabinary_engine::error::CrabinaryError;
use rustc_hir::def_id::LOCAL_CRATE;
use rustc_interface::{Linker, interface::Compiler};
use rustc_metadata::EncodedMetadata;
use rustc_middle::dep_graph::WorkProductMap;
use rustc_middle::ty::TyCtxt;
use rustc_session::config::{DebugInfo, OutFileName, OutputFilenames, OutputType};
use rustc_session::output::filename_for_input;
use rustc_session::{IncrCompSession, Session};
use rustc_structures::CrateType;

use self::rustc_codegen_ssa::traits::CodegenBackend;
use self::rustc_codegen_ssa::{CompiledModules, CrateInfo};
use self::rustc_target::spec::SplitDebuginfo;

use crate::svh::{
    ArchiveEvidence, CRATE_HASH_LEN, patch_rlib_svh, patch_rmeta_svh, read_rlib_svh, read_rmeta_svh,
};

type Identity = (u64, u64, i64, i64, u64);
type UnitFiles = HashMap<PathBuf, (ArtifactKind, Identity)>;
type CompanionDigests = HashMap<String, (ArtifactKind, SnapshotHash, u64)>;

struct RequiredOutput {
    path: PathBuf,
    kind: ArtifactKind,
    native_link: Option<CrateType>,
}

pub(crate) struct Outputs {
    required: Vec<RequiredOutput>,
    before: UnitFiles,
    observed: UnitFiles,
    archive: Option<ArchiveEvidence>,
    prior: Option<Prior>,
}

/// Rustc's `Linker` owns the final, post-LTO modules. Observe their identities at
/// the handoff to the real linker, before it can move or replace a companion.
struct OutputObserver<'a> {
    backend: &'a dyn CodegenBackend,
    required: Cell<Option<Result<UnitFiles, CrabinaryError>>>,
    capture_archive: bool,
    archive: Cell<Option<io::Result<ArchiveEvidence>>>,
}

impl CodegenBackend for OutputObserver<'_> {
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
        let result = self
            .backend
            .join_codegen(ongoing, sess, incremental, outputs, info);
        self.required
            .set(Some(generated_files(sess, &result.0, outputs)));
        result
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
        if self.capture_archive {
            self.archive.set(Some(ArchiveEvidence::capture(
                &modules,
                &metadata,
                &info.crate_types,
            )));
        }
        self.backend.link(sess, modules, info, metadata, outputs);
    }
}

fn output_path(outputs: &OutputFilenames, ty: OutputType) -> Result<PathBuf, CrabinaryError> {
    match outputs.path(ty) {
        OutFileName::Real(path) => Ok(path),
        OutFileName::Stdout => Err(CrabinaryError::InvalidInput {
            context: "native outputs",
            detail: format!("--emit={} output must be a file", ty.shorthand()),
        }),
    }
}

fn emission_kind(ty: OutputType) -> ArtifactKind {
    match ty {
        OutputType::Metadata => ArtifactKind::Rmeta,
        OutputType::DepInfo => ArtifactKind::DepInfo,
        OutputType::Object => ArtifactKind::Object,
        _ => ArtifactKind::Other,
    }
}

fn split_debug_link(sess: &Session) -> bool {
    sess.opts.output_types.should_link()
        && sess.opts.debuginfo != DebugInfo::None
        && sess.split_debuginfo() == SplitDebuginfo::Unpacked
}

fn generated_files(
    sess: &Session,
    modules: &CompiledModules,
    outputs: &OutputFilenames,
) -> Result<UnitFiles, CrabinaryError> {
    let mut files = UnitFiles::new();
    let mut record = |path: PathBuf, kind| -> Result<(), CrabinaryError> {
        let meta = fs::symlink_metadata(&path)
            .map_err(|err| CrabinaryError::io_path("stat generated output", &path, err))?;
        if files.insert(path, (kind, identity(&meta))).is_some() {
            return Err(CrabinaryError::InvalidInput {
                context: "native outputs",
                detail: "conflicting code generation output paths".to_owned(),
            });
        }
        Ok(())
    };
    for &ty in outputs.outputs.keys() {
        if ty == OutputType::Exe {
            continue;
        }
        let kind = emission_kind(ty);
        if modules.modules.len() > 1
            && matches!(
                ty,
                OutputType::Assembly
                    | OutputType::Bitcode
                    | OutputType::LlvmAssembly
                    | OutputType::Object
                    | OutputType::ThinLinkBitcode
            )
        {
            for module in &modules.modules {
                record(outputs.temp_path_for_cgu(ty, &module.name), kind)?;
            }
        } else {
            record(output_path(outputs, ty)?, kind)?;
        }
    }
    retained_module_files(sess, modules, record)?;
    Ok(files)
}

fn retained_module_files(
    sess: &Session,
    modules: &CompiledModules,
    mut record: impl FnMut(PathBuf, ArtifactKind) -> Result<(), CrabinaryError>,
) -> Result<(), CrabinaryError> {
    let save = sess.opts.cg.save_temps;
    let numbered = sess.codegen_units().as_usize() > 1;
    let types = &sess.opts.output_types;
    let unlinked_objects =
        !types.should_link() && numbered && types.contains_key(&OutputType::Object);
    let keep_bitcode = save || (numbered && types.contains_key(&OutputType::Bitcode));
    let split = split_debug_link(sess);
    for module in modules
        .modules
        .iter()
        .chain(modules.allocator_module.iter().filter(|_| save))
    {
        if (save || unlinked_objects || split)
            && let Some(path) = &module.dwarf_object
        {
            record(path.clone(), ArtifactKind::Dwo)?;
        }
        let keep_object = save || unlinked_objects || (split && module.dwarf_object.is_none());
        let per_cgu = modules.modules.len() > 1
            && module.kind == self::rustc_codegen_ssa::ModuleKind::Regular;
        for (ty, path, keep) in [
            (OutputType::Object, &module.object, keep_object),
            (OutputType::Bitcode, &module.bytecode, keep_bitcode),
            (OutputType::Assembly, &module.assembly, save),
            (OutputType::LlvmAssembly, &module.llvm_ir, save),
        ] {
            if keep
                && !(per_cgu && types.contains_key(&ty))
                && let Some(path) = path
            {
                record(path.clone(), emission_kind(ty))?;
            }
        }
    }
    Ok(())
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
    fn capture(
        req: &CompileUnitRequest<'_>,
        stem: &str,
        links: &[RequiredOutput],
        before: &UnitFiles,
    ) -> Option<Self> {
        let dir = Path::new(req.repack_svh?.prior_dir);
        if links.is_empty() {
            return None;
        }
        let old = fs::metadata(dir).ok()?;
        let out = fs::metadata(req.out_dir).ok()?;
        if (old.dev(), old.ino()) != (out.dev(), out.ino()) {
            return Some(Self::Leased(unit_files(dir, stem, links).ok()?));
        }

        let metadata = req.emit_kind.split(',').any(|kind| kind == "metadata");
        let saved = before
            .iter()
            .filter(|(_, (kind, _))| {
                *kind == ArtifactKind::Rlib || (metadata && *kind == ArtifactKind::Rmeta)
            })
            .map(|(path, (kind, _))| artifact(path, *kind, None))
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
                    prior.push(artifact(&path, art.kind, None).ok()?);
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
    pub(crate) fn from_compiler(
        req: &CompileUnitRequest<'_>,
        tcx: TyCtxt<'_>,
    ) -> Result<Self, CrabinaryError> {
        let sess = tcx.sess;
        if !sess.opts.output_types.should_link() {
            let mut capture = Self::begin(req, &sess.opts.cg.extra_filename, Vec::new())?;
            if !sess.opts.output_types.should_codegen() {
                let outputs = tcx.output_filenames(());
                for &ty in outputs.outputs.keys() {
                    capture.required.push(RequiredOutput {
                        path: output_path(outputs, ty)?,
                        kind: emission_kind(ty),
                        native_link: None,
                    });
                }
            }
            return Ok(capture);
        }
        let mut links = Vec::with_capacity(tcx.crate_types().len());
        let outputs = tcx.output_filenames(());
        let name = tcx.crate_name(LOCAL_CRATE);
        for &ty in tcx.crate_types() {
            let OutFileName::Real(path) = filename_for_input(sess, ty, name, outputs) else {
                return Err(CrabinaryError::InvalidInput {
                    context: "native outputs",
                    detail: "link output must be a file".to_owned(),
                });
            };
            let kind = match ty {
                CrateType::Executable => ArtifactKind::Executable,
                CrateType::Rlib => ArtifactKind::Rlib,
                _ => ArtifactKind::Other,
            };
            if !matches!(ty, CrateType::Rlib | CrateType::StaticLib)
                && sess.opts.debuginfo != DebugInfo::None
                && sess.split_debuginfo() == SplitDebuginfo::Packed
                && !sess.target.is_like_darwin
                && !sess.target.is_like_windows
            {
                links.push(RequiredOutput {
                    path: path.with_added_extension("dwp"),
                    kind: ArtifactKind::Other,
                    native_link: None,
                });
            }
            links.push(RequiredOutput {
                path,
                kind,
                native_link: (sess.opts.target_triple.tuple() == SUPPORTED_DEV_POLICY_TARGET)
                    .then_some(ty),
            });
        }
        if links.is_empty() {
            return Err(CrabinaryError::InvalidInput {
                context: "native outputs",
                detail: "missing link output name".to_owned(),
            });
        }
        Self::begin(req, &sess.opts.cg.extra_filename, links)
    }

    fn begin(
        req: &CompileUnitRequest<'_>,
        extra_filename: &str,
        links: Vec<RequiredOutput>,
    ) -> Result<Self, CrabinaryError> {
        let stem = format!("{}{extra_filename}", req.crate_name);
        let before = unit_files(Path::new(req.out_dir), &stem, &links)?;
        let prior = Prior::capture(req, &stem, &links, &before);
        Ok(Self {
            required: links,
            before,
            observed: UnitFiles::new(),
            archive: None,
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
        let capture_archive = self.required.iter().any(|output| {
            matches!(
                output.native_link,
                Some(CrateType::Rlib | CrateType::StaticLib)
            )
        });
        if !sess.opts.output_types.should_codegen()
            || (!capture_archive
                && !split_debug_link(sess)
                && !sess.opts.cg.save_temps
                && sess
                    .opts
                    .output_types
                    .keys()
                    .all(|&ty| ty == OutputType::Exe))
        {
            linker.link(sess, incremental, backend);
            return Ok(());
        }
        let observer = OutputObserver {
            backend,
            required: Cell::new(None),
            capture_archive,
            archive: Cell::new(None),
        };
        linker.link(sess, incremental, &observer);
        self.archive = observer
            .archive
            .into_inner()
            .transpose()
            .map_err(|err| CrabinaryError::io("capture native archive inputs", err))?;
        let required =
            observer
                .required
                .into_inner()
                .ok_or_else(|| CrabinaryError::InvalidInput {
                    context: "native outputs",
                    detail: "missing code generation evidence".to_owned(),
                })?;
        self.observed = required?;
        Ok(())
    }

    fn fresh_artifacts(&self) -> Result<Vec<ProducedArtifact>, CrabinaryError> {
        let required = self
            .required
            .iter()
            .map(|output| (&output.path, output.kind, output.native_link, None));
        let observed = self
            .observed
            .iter()
            .map(|(path, &(kind, stamp))| (path, kind, None, Some(stamp)));
        let count = self.required.len() + self.observed.len();
        let mut seen = HashSet::new();
        let mut emitted = Vec::with_capacity(count);
        for (path, kind, native_link, expected) in required.chain(observed) {
            let meta = fs::symlink_metadata(path)
                .map_err(|err| CrabinaryError::io_path("stat native output", path, err))?;
            let stamp = identity(&meta);
            if !meta.is_file()
                || self.before.get(path).is_some_and(|&(_, old)| old == stamp)
                || expected.is_some_and(|observed| observed != stamp)
                || (count > 1 && !seen.insert((meta.dev(), meta.ino())))
            {
                return Err(CrabinaryError::InvalidInput {
                    context: "native outputs",
                    detail: format!("stale, changed or conflicting output {}", path.display()),
                });
            }
            let native_link = native_link.map(|ty| (ty, self.archive.as_ref()));
            emitted.push(artifact(path, kind, native_link)?);
        }
        emitted.sort_unstable_by(|a, b| a.path.cmp(&b.path));
        Ok(emitted)
    }

    pub(crate) fn finish(
        self,
        req: &CompileUnitRequest<'_>,
        i09: &I09Summary,
        i10: &mut I10Summary,
    ) -> Result<(Vec<ProducedArtifact>, bool), CrabinaryError> {
        let mut emitted = self.fresh_artifacts()?;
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
            (art.digest, art.byte_len) = digest(path, None)?;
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

fn output_kind(file: &str, stem: &str, base: &str) -> Option<ArtifactKind> {
    if file
        .strip_prefix("lib")
        .and_then(|name| name.strip_prefix(stem))
        == Some(".rmeta")
    {
        return Some(ArtifactKind::Rmeta);
    }
    let extension = file.strip_prefix(base)?.strip_prefix('.')?;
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

fn unit_files(
    dir: &Path,
    stem: &str,
    links: &[RequiredOutput],
) -> Result<UnitFiles, CrabinaryError> {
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
        let Some(kind) = links
            .iter()
            .find_map(|required| {
                (required.path.file_name() == Some(file.as_ref())).then_some(required.kind)
            })
            .or_else(|| output_kind(file, stem, base))
        else {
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

fn digest(
    path: &Path,
    native_link: Option<(CrateType, Option<&ArchiveEvidence>)>,
) -> Result<(SnapshotHash, u64), CrabinaryError> {
    let mut file =
        File::open(path).map_err(|err| CrabinaryError::io_path("open output", path, err))?;
    if let Some((ty, archive)) = native_link {
        let valid = match ty {
            CrateType::Rlib | CrateType::StaticLib => {
                let evidence = archive.ok_or_else(|| CrabinaryError::InvalidInput {
                    context: "native outputs",
                    detail: format!("missing archive inputs for {}", path.display()),
                })?;
                evidence.matches(&file, ty)
            }
            _ => elf::valid_native_image(&file, ty),
        }
        .map_err(|err| CrabinaryError::io_path("read native output", path, err))?;
        if !valid {
            return Err(CrabinaryError::InvalidInput {
                context: "native outputs",
                detail: format!("invalid {ty:?} output {}", path.display()),
            });
        }
        file.rewind()
            .map_err(|err| CrabinaryError::io_path("rewind native output", path, err))?;
    }
    digest_file(&mut file, path)
}

fn digest_file(file: &mut File, path: &Path) -> Result<(SnapshotHash, u64), CrabinaryError> {
    let mut hasher = blake3::Hasher::new();
    let len = io::copy(file, &mut hasher)
        .map_err(|err| CrabinaryError::io_path("hash output", path, err))?;
    Ok((SnapshotHash::from_bytes(*hasher.finalize().as_bytes()), len))
}

fn artifact(
    path: &Path,
    kind: ArtifactKind,
    native_link: Option<(CrateType, Option<&ArchiveEvidence>)>,
) -> Result<ProducedArtifact, CrabinaryError> {
    let (digest, byte_len) = digest(path, native_link)?;
    Ok(ProducedArtifact {
        kind,
        path: path.display().to_string(),
        digest,
        byte_len,
        mandatory: kind != ArtifactKind::DepInfo,
    })
}

#[cfg(test)]
mod tests {
    use crabinary_engine::adapter::{CodegenPath, FallbackReason};
    use crabinary_engine::wire::StrListView;

    use super::*;
    use crate::tests::{TempTestDir, config_id, saved_disk, unit_id};

    #[test]
    fn capture_skips_only_the_replaced_companion() -> Result<(), CrabinaryError> {
        let dir = TempTestDir::new("companion-identity");
        let debug = dir.write("probe.unit.rcgu.dwo", "debug");
        let object = dir.write("probe.unit.rcgu.o", "code");
        let before = unit_files(dir.path(), "probe", &[])?;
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
        let mut capture = Outputs::begin(&req, "_v2", Vec::new())?;
        dir.write("probe_v2.notes.rcgu.txt", "not a compiler output");
        dir.write("probe_v2.notes.rcgu.o", "linker notes");
        let object = dir.write("probe_v2.unit.rcgu.o", "code");
        let debug = dir.write("probe_v2.unit.rcgu.dwo", "debug");
        for (path, kind) in [(&object, ArtifactKind::Object), (&debug, ArtifactKind::Dwo)] {
            let meta = fs::symlink_metadata(path)
                .map_err(|err| CrabinaryError::io_path("stat test companion", path, err))?;
            capture
                .observed
                .insert(path.clone(), (kind, identity(&meta)));
        }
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
