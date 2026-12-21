use std::collections::{HashMap, HashSet};
use std::fs::{self, File};
use std::io;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, RenameFlags};

use super::{
    CrabinaryError, GenerationManifest, GenerationStore, ManifestPin, SnapshotHash,
    check_private_dir, ensure_private_dir, entries, invalid, load_manifest, manifest_metadata,
    same_file, sync_parent, unique_dir,
};

pub(super) fn conflict_key(dir: &Path) -> Option<SnapshotHash> {
    let (digest, _) = dir.file_name()?.to_str()?.split_once('-')?;
    SnapshotHash::from_hex(digest).ok()
}

fn corrupt(key: SnapshotHash) -> CrabinaryError {
    CrabinaryError::CacheCorrupt {
        digest: key.to_string(),
        detail: "untraceable conflict evidence".to_owned(),
    }
}

pub(super) fn fingerprint(
    old: &ManifestPin,
    incoming: &ManifestPin,
) -> Result<SnapshotHash, CrabinaryError> {
    let mut hash = blake3::Hasher::new();
    for pin in [old, incoming] {
        let meta = pin
            .file
            .metadata()
            .map_err(|err| CrabinaryError::io("stat publication identity", err))?;
        hash.update(&meta.dev().to_le_bytes());
        hash.update(&meta.ino().to_le_bytes());
        hash.update(pin.digest.as_bytes());
    }
    Ok(SnapshotHash::from_bytes(*hash.finalize().as_bytes()))
}

/// Both pins are installed with the seal, before the live lock or publication can be unlinked.
/// Checking their identities separately from the two archive entries lets admission distinguish a
/// successor even when a side has been lost. Collection still requires both original entries.
pub(super) fn seal(
    prepared: &Path,
    plan: &Path,
    old: &ManifestPin,
    incoming: &ManifestPin,
) -> Result<PathBuf, CrabinaryError> {
    for (side, pin) in [
        ("existing.manifest", "publication.pin"),
        ("incoming.manifest", "proposal.pin"),
    ] {
        fs::hard_link(prepared.join(side), prepared.join(pin))
            .map_err(|err| CrabinaryError::io_path("pin conflict evidence", prepared, err))?;
    }
    sync_parent(&prepared.join("publication.pin"))?;
    let name = prepared
        .file_name()
        .ok_or_else(|| invalid("unnamed conflict directory"))?;
    let pair = plan
        .join(name)
        .with_extension(format!("{}.sealed", fingerprint(old, incoming)?));
    install_directory(prepared, &pair)?;
    Ok(pair)
}

pub(super) fn install_directory(prepared: &Path, dst: &Path) -> Result<(), CrabinaryError> {
    rustix::fs::renameat_with(CWD, prepared, CWD, dst, RenameFlags::NOREPLACE)
        .map_err(|err| CrabinaryError::io_path("install publication evidence", dst, err.into()))?;
    sync_parent(dst)?;
    sync_parent(prepared)
}

pub(super) struct Conflict {
    pub(super) old: GenerationManifest,
    pub(super) publication_digest: SnapshotHash,
    pub(super) incoming: GenerationManifest,
    original: File,
    proposal: File,
}

impl Conflict {
    fn identity(dir: &Path, k1: SnapshotHash, key: SnapshotHash) -> Result<Self, CrabinaryError> {
        check_private_dir(dir)?;
        let stamp = dir.file_stem().and_then(|stem| Path::new(stem).extension());
        let (existing, proposed) = if stamp.is_some() {
            ("publication.pin", "proposal.pin")
        } else {
            ("existing.manifest", "incoming.manifest")
        };
        let side = |name: &str| {
            load_manifest(&dir.join(name), k1, key, None)?
                .into_stored()
                .ok_or_else(|| corrupt(key))
        };
        let (old, pin) = side(existing)?;
        let (incoming, other) = side(proposed)?;
        if old == incoming {
            return Err(corrupt(key));
        }
        if let Some(stamp) = stamp
            && stamp.to_str().and_then(|s| SnapshotHash::from_hex(s).ok())
                != Some(fingerprint(&pin, &other)?)
        {
            return Err(corrupt(key));
        }
        Ok(Self {
            old,
            publication_digest: pin.digest,
            incoming,
            original: pin.file,
            proposal: other.file,
        })
    }

    fn contains(&self, path: &Path) -> Result<bool, CrabinaryError> {
        Ok(same_file(&self.original, path)? || same_file(&self.proposal, path)?)
    }

    pub(super) fn retire(&self, store: &GenerationStore) -> Result<bool, CrabinaryError> {
        let k1 = self.old.k1;
        let key = self.old.generation_key();
        let plan = store.generation_dir(k1);
        if manifest_metadata(&plan)?.is_none() {
            return Ok(false);
        }
        check_private_dir(&plan)?;
        let current = store.manifest_path(k1, key);
        if !self.contains(&current)? {
            return Ok(false);
        }
        if manifest_metadata(&current.with_extension("enrich"))?.is_some() {
            store.retire_disputed_enrichment(&current, &self.old, self.publication_digest)?;
        }
        let lock = store.lock_path(k1, key);
        if let Err(err) = fs::remove_file(&lock)
            && err.kind() != io::ErrorKind::NotFound
        {
            return Err(CrabinaryError::io_path("retire generation lock", lock, err));
        }
        fs::remove_file(&current)
            .map_err(|err| CrabinaryError::io_path("retire disputed manifest", &current, err))?;
        sync_parent(&current)?;
        Ok(true)
    }

    pub(super) fn trace(
        dir: &Path,
        k1: SnapshotHash,
        key: SnapshotHash,
    ) -> Result<Self, CrabinaryError> {
        let pair = Self::identity(dir, k1, key)?;
        if !same_file(&pair.original, &dir.join("existing.manifest"))?
            || !same_file(&pair.proposal, &dir.join("incoming.manifest"))?
        {
            return Err(corrupt(key));
        }
        Ok(pair)
    }
}

/// One index per transaction. A plan with many candidates is enumerated once, not once per key.
#[derive(Default)]
pub(super) struct Disputes {
    plans: HashSet<SnapshotHash>,
    pairs: HashMap<SnapshotHash, Vec<PathBuf>>,
}

impl Disputes {
    pub(super) fn index(
        &mut self,
        store: &GenerationStore,
        k1: SnapshotHash,
        live: impl Iterator<Item = Result<fs::DirEntry, CrabinaryError>>,
    ) -> Result<(), CrabinaryError> {
        self.plans.insert(k1);
        for entry in live {
            let path = entry?.path();
            if let Some(key) = conflict_key(&path)
                && (path.extension().is_some_and(|s| s == "sealed")
                    || manifest_metadata(&path.join("existing.manifest"))?.is_some())
            {
                self.pairs.entry(key).or_default().push(path);
            }
        }
        let isolated = store.root.join("isolated").join(k1.to_string());
        if manifest_metadata(&isolated)?.is_some() {
            check_private_dir(&isolated)?;
            for entry in entries(&isolated)? {
                let dir = entry?.path();
                let key =
                    conflict_key(&dir).ok_or_else(|| invalid("invalid isolated generation key"))?;
                if !rejected(&dir)? {
                    self.pairs.entry(key).or_default().push(dir);
                }
            }
        }
        Ok(())
    }

    pub(super) fn disputed(
        &mut self,
        store: &GenerationStore,
        k1: SnapshotHash,
        key: SnapshotHash,
    ) -> Result<bool, CrabinaryError> {
        let plan = store.generation_dir(k1);
        if !self.plans.contains(&k1) {
            check_private_dir(&plan)?;
            self.index(store, k1, entries(&plan)?)?;
        }
        let Some(pairs) = self.pairs.get(&key) else {
            return Ok(false);
        };
        let current = store.manifest_path(k1, key);
        for dir in pairs {
            match Conflict::identity(dir, k1, key) {
                Ok(pair) if !pair.contains(&current)? => {}
                Ok(_) | Err(CrabinaryError::CacheCorrupt { .. }) => return Ok(true),
                Err(err) => return Err(err),
            }
        }
        Ok(false)
    }
}

pub(super) fn rejected(dir: &Path) -> Result<bool, CrabinaryError> {
    if dir.extension().is_none_or(|ext| ext != "rejected") {
        return Ok(false);
    }
    check_private_dir(dir)?;
    Ok(
        manifest_metadata(&dir.join("rejected.manifest"))?.is_some_and(|m| !m.is_dir())
            && manifest_metadata(&dir.join("publication.pin"))?.is_none()
            && manifest_metadata(&dir.join("proposal.pin"))?.is_none()
            && manifest_metadata(&dir.join("existing.manifest"))?.is_none()
            && manifest_metadata(&dir.join("incoming.manifest"))?.is_none(),
    )
}

impl GenerationStore {
    fn isolated_plan(&self, k1: SnapshotHash) -> Result<PathBuf, CrabinaryError> {
        let root = self.root.join("isolated");
        check_private_dir(&root)?;
        let dir = root.join(k1.to_string());
        ensure_private_dir(&dir)?;
        Ok(dir)
    }

    pub(super) fn isolate_rejected(
        &self,
        k1: SnapshotHash,
        key: SnapshotHash,
        path: &Path,
    ) -> Result<PathBuf, CrabinaryError> {
        let dir = self.isolated_plan(k1)?;
        let prepared = unique_dir(&self.root.join("staging"), key)?;
        let _cleanup = std::mem::DropGuard::new(&prepared, |dir| {
            let _ = fs::remove_dir_all(dir);
        });
        let rejected = prepared.join("rejected.manifest");
        fs::hard_link(path, &rejected)
            .map_err(|err| CrabinaryError::io_path("preserve rejected manifest", path, err))?;
        sync_parent(&rejected)?;
        let isolated = dir
            .join(
                prepared
                    .file_name()
                    .ok_or_else(|| invalid("unnamed rejection"))?,
            )
            .with_extension("rejected");
        install_directory(&prepared, &isolated)?;
        fs::remove_file(path)
            .map_err(|err| CrabinaryError::io_path("retire rejected manifest", path, err))?;
        sync_parent(path)?;
        Ok(isolated)
    }

    pub(super) fn archive_conflict(
        &self,
        k1: SnapshotHash,
        key: SnapshotHash,
        pair: &Path,
    ) -> Result<PathBuf, CrabinaryError> {
        Conflict::trace(pair, k1, key)?.retire(self)?;
        let dir = self.isolated_plan(k1)?;
        let isolated = dir.join(
            pair.file_name()
                .ok_or_else(|| invalid("unnamed conflict"))?,
        );
        install_directory(pair, &isolated)?;
        Ok(isolated)
    }
}
