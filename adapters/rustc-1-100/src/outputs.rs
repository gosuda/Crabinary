//! Native outputs belong to one invocation; old files can only supply verified reuse evidence.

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

use crate::svh::{CRATE_HASH_LEN, patch_rlib_svh, patch_rmeta_svh, read_rlib_svh, read_rmeta_svh};

type Identity = (u64, u64, i64, i64, u64);
type UnitFiles = HashMap<(PathBuf, ArtifactKind), Identity>;

pub(crate) struct Outputs {
    stem: String,
    before: UnitFiles,
    prior: Option<(Vec<ProducedArtifact>, [u8; CRATE_HASH_LEN])>,
}

impl Outputs {
    pub(crate) fn begin(
        req: &CompileUnitRequest<'_>,
        extra_filename: &str,
    ) -> Result<Self, CrabinaryError> {
        let stem = format!("{}{extra_filename}", req.crate_name);
        let before = unit_files(Path::new(req.out_dir), &stem)?;
        let prior = req.repack_svh.and_then(|proof| {
            let files = unit_files(Path::new(proof.prior_dir), &stem).ok()?;
            let outputs = artifacts(files.into_keys()).ok()?;
            let hash = library_svh(&outputs)?;
            Some((outputs, hash))
        });
        Ok(Self {
            stem,
            before,
            prior,
        })
    }

    pub(crate) fn finish(
        self,
        req: &CompileUnitRequest<'_>,
        i09: &I09Summary,
        i10: &mut I10Summary,
    ) -> Result<(Vec<ProducedArtifact>, bool), CrabinaryError> {
        let files = unit_files(Path::new(req.out_dir), &self.stem)?;
        let changed = files
            .into_iter()
            .filter_map(|(file, stamp)| (self.before.get(&file) != Some(&stamp)).then_some(file));
        let mut emitted = artifacts(changed)?;
        verify_requested(req.emit_kind, &emitted)?;
        i10.companions_hash = companion_contract(&emitted);
        let (Some(proof), Some((prior, svh))) = (req.repack_svh, self.prior) else {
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
        _ => cgu.map(|_| ArtifactKind::Other),
    }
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
            files.insert(
                (path, kind),
                (
                    meta.dev(),
                    meta.ino(),
                    meta.ctime(),
                    meta.ctime_nsec(),
                    meta.len(),
                ),
            );
        }
    }
    Ok(files)
}

fn digest(path: &Path) -> Result<(SnapshotHash, u64), CrabinaryError> {
    let mut file =
        File::open(path).map_err(|err| CrabinaryError::io_path("open output", path, err))?;
    let mut hasher = blake3::Hasher::new();
    let len = io::copy(&mut file, &mut hasher)
        .map_err(|err| CrabinaryError::io_path("hash output", path, err))?;
    Ok((SnapshotHash::from_bytes(*hasher.finalize().as_bytes()), len))
}

fn artifacts(
    paths: impl Iterator<Item = (PathBuf, ArtifactKind)>,
) -> Result<Vec<ProducedArtifact>, CrabinaryError> {
    let mut outputs = Vec::new();
    for (path, kind) in paths {
        let (digest, byte_len) = digest(&path)?;
        outputs.push(ProducedArtifact {
            kind,
            path: path.display().to_string(),
            digest,
            byte_len,
            mandatory: kind != ArtifactKind::DepInfo,
        });
    }
    outputs.sort_unstable_by(|a, b| a.path.cmp(&b.path));
    Ok(outputs)
}
