use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::FlockOperation;
use rustix::io::Errno;

use super::conflict::{Conflict, conflict_key, rejected};
use super::{
    CrabinaryError, GcReport, GenerationManifest, GenerationStore, ReadOutcome, SnapshotHash,
    StoredArtifactEntry, check_private_dir, entries, invalid, load_manifest, manifest_metadata,
    open_lock_file, sync_parent,
};

type Candidate = (PathBuf, Vec<SnapshotHash>, Vec<StoredArtifactEntry>);

#[derive(Default)]
struct Collection {
    archived: HashSet<SnapshotHash>,
    archive_predecessors: Vec<SnapshotHash>,
    records: HashMap<SnapshotHash, Candidate>,
    blobs: HashSet<SnapshotHash>,
}

impl GenerationStore {
    /// Collects obsolete unleased generations after tracing retained predecessor references.
    /// An unreadable retained generation or predecessor defers reclamation until it can be traced.
    ///
    /// # Errors
    /// Reports I/O failures and refuses to sweep with incomplete conflict evidence.
    pub fn gc_unreferenced(
        &self,
        mut is_obsolete: impl FnMut(&GenerationManifest) -> bool,
    ) -> Result<GcReport, CrabinaryError> {
        let _transaction = self.transaction(FlockOperation::LockExclusive)?;
        let mut report = GcReport::default();
        let mut live = Collection::default();
        let mut pending = Vec::new();
        let mut rejected = Vec::new();
        let mut defer_sweep = false;
        for entry in entries(&self.root.join("generations"))? {
            let dir = entry?.path();
            let Some(k1) = dir
                .file_name()
                .and_then(|s| s.to_str())
                .and_then(|s| SnapshotHash::from_hex(s).ok())
            else {
                continue;
            };
            check_private_dir(&dir)?;
            for (key, readers) in generation_keys(self, k1, &dir)? {
                let path = self.manifest_path(k1, key);
                let slot = self.lock_path(k1, key);
                let active = !readers.is_empty()
                    || (manifest_metadata(&slot)?.is_some() && lease_active(&slot)?);
                if active {
                    report.skipped_active_generations += 1;
                }
                let ReadOutcome::Stored((manifest, pin)) = load_manifest(&path, k1, key, None)?
                else {
                    if active {
                        defer_sweep = true;
                        continue;
                    }
                    if manifest_metadata(&path)?.is_some() {
                        rejected.push(path);
                    }
                    continue;
                };
                if active && readers.as_slice() != [pin.digest] {
                    defer_sweep = true;
                    continue;
                }
                if active || !is_obsolete(&manifest) {
                    pending.push(key);
                }
                live.records.insert(
                    key,
                    (path, manifest.predecessor_generations, manifest.artifacts),
                );
            }
        }
        self.mark_conflicts(&mut live)?;
        for key in live.archive_predecessors {
            if !live.archived.contains(&key) || live.records.contains_key(&key) {
                pending.push(key);
            }
        }
        let mut traced = HashSet::new();
        while let Some(key) = pending.pop() {
            if let Some((_, predecessors, artifacts)) = live.records.remove(&key) {
                traced.insert(key);
                pending.extend(predecessors);
                mark_artifacts(&mut live.blobs, &artifacts);
            } else if !traced.contains(&key) {
                defer_sweep = true;
                break;
            }
        }
        if defer_sweep {
            self.sweep_blobs(None, &mut report)?;
            return Ok(report);
        }
        for path in rejected
            .into_iter()
            .chain(live.records.into_values().map(|(path, ..)| path))
        {
            fs::remove_file(&path)
                .map_err(|err| CrabinaryError::io_path("remove obsolete manifest", &path, err))?;
            sync_parent(&path)?;
            report.removed_generations += 1;
        }
        self.sweep_blobs(Some(&live.blobs), &mut report)?;
        Ok(report)
    }

    fn mark_conflicts(&self, live: &mut Collection) -> Result<(), CrabinaryError> {
        let root = self.root.join("isolated");
        check_private_dir(&root)?;
        for entry in entries(&root)? {
            let dir = entry?.path();
            check_private_dir(&dir)?;
            for bundle in entries(&dir)? {
                mark_quarantined_bundle(self, &bundle?.path(), live)?;
            }
        }
        Ok(())
    }

    fn sweep_blobs(
        &self,
        live_blobs: Option<&HashSet<SnapshotHash>>,
        report: &mut GcReport,
    ) -> Result<(), CrabinaryError> {
        for shard in entries(&self.root.join("blobs"))? {
            let shard = shard?.path();
            let Some(prefix) = shard.file_name().and_then(|s| s.to_str()) else {
                continue;
            };
            if prefix.len() != 2 {
                continue;
            }
            check_private_dir(&shard)?;
            for file in entries(&shard)? {
                let file = file?;
                let Ok(digest) = SnapshotHash::from_hex(&format!(
                    "{prefix}{}",
                    file.file_name().to_string_lossy()
                )) else {
                    continue;
                };
                if live_blobs.is_none_or(|live| live.contains(&digest)) {
                    report.retained_blobs += 1;
                } else {
                    let path = file.path();
                    let meta = fs::symlink_metadata(&path).map_err(|err| {
                        CrabinaryError::io_path("stat unreferenced blob", &path, err)
                    })?;
                    fs::remove_file(&path).map_err(|err| {
                        CrabinaryError::io_path("remove unreferenced blob", &path, err)
                    })?;
                    report.removed_blobs += 1;
                    if meta.nlink() == 1 {
                        report.freed_bytes = report.freed_bytes.saturating_add(meta.len());
                    }
                }
            }
        }
        Ok(())
    }
}

fn mark_artifacts(live: &mut HashSet<SnapshotHash>, artifacts: &[StoredArtifactEntry]) {
    live.extend(
        artifacts
            .iter()
            .filter(|entry| !entry.optional_omitted)
            .map(|entry| entry.blob_digest),
    );
}

fn mark_quarantined_bundle(
    store: &GenerationStore,
    dir: &Path,
    live: &mut Collection,
) -> Result<(), CrabinaryError> {
    check_private_dir(dir)?;
    let Some(k1) = dir
        .parent()
        .and_then(Path::file_name)
        .and_then(|s| s.to_str())
        .and_then(|s| SnapshotHash::from_hex(s).ok())
    else {
        return Err(invalid("invalid isolated plan key"));
    };
    let Some(key) = conflict_key(dir) else {
        return Err(invalid("invalid isolated generation key"));
    };
    if !rejected(dir)? {
        let pair = Conflict::trace(dir, k1, key)?;
        if pair.retire(store)? {
            live.records.remove(&key);
        }
        mark_artifacts(&mut live.blobs, &pair.old.artifacts);
        mark_artifacts(&mut live.blobs, &pair.incoming.artifacts);
        live.archived.insert(key);
        live.archive_predecessors
            .extend(pair.old.predecessor_generations);
    }
    Ok(())
}

fn lease_active(path: &Path) -> Result<bool, CrabinaryError> {
    let guard = open_lock_file(path)?;
    match rustix::fs::flock(&guard, FlockOperation::NonBlockingLockExclusive) {
        Ok(()) => Ok(false),
        Err(Errno::WOULDBLOCK) => Ok(true),
        Err(err) => Err(CrabinaryError::io_path(
            "check generation lease",
            path,
            err.into(),
        )),
    }
}

fn reader_identity(path: &Path) -> Result<(SnapshotHash, SnapshotHash), CrabinaryError> {
    let (key, digest) = path
        .file_stem()
        .and_then(|stem| stem.to_str())
        .and_then(|stem| stem.split_once('.'))
        .ok_or_else(|| invalid("invalid generation reader"))?;
    Ok((
        SnapshotHash::from_hex(key)?,
        SnapshotHash::from_hex(digest)?,
    ))
}

fn generation_keys(
    store: &GenerationStore,
    k1: SnapshotHash,
    dir: &Path,
) -> Result<HashMap<SnapshotHash, Vec<SnapshotHash>>, CrabinaryError> {
    let mut keys = HashMap::<_, Vec<_>>::new();
    let mut pairs = Vec::new();
    for entry in entries(dir)? {
        let path = entry?.path();
        if let Some(key) = conflict_key(&path) {
            check_private_dir(&path)?;
            pairs.push((key, path));
            continue;
        }
        if path.extension().is_some_and(|ext| ext == "lease") {
            if lease_active(&path)? {
                let (key, digest) = reader_identity(&path)?;
                keys.entry(key).or_default().push(digest);
            } else {
                fs::remove_file(&path).map_err(|err| {
                    CrabinaryError::io_path("remove expired generation reader", &path, err)
                })?;
            }
            continue;
        }
        if matches!(
            path.extension().and_then(|s| s.to_str()),
            Some("manifest" | "lock")
        ) && let Some(key) = path
            .file_stem()
            .and_then(|s| s.to_str())
            .and_then(|s| SnapshotHash::from_hex(s).ok())
        {
            keys.entry(key).or_default();
        }
    }
    for (key, pair) in pairs {
        let incoming = pair.join("incoming.manifest");
        if pair.extension().is_some_and(|ext| ext == "sealed")
            || manifest_metadata(&pair.join("existing.manifest"))?.is_some()
        {
            store.archive_conflict(k1, key, &pair)?;
            continue;
        }
        if let Err(err) = fs::remove_file(&incoming)
            && err.kind() != std::io::ErrorKind::NotFound
        {
            return Err(CrabinaryError::io_path(
                "roll back pending manifest",
                incoming,
                err,
            ));
        }
        fs::remove_dir(&pair)
            .map_err(|err| CrabinaryError::io_path("remove unfinished pair", &pair, err))?;
        sync_parent(&pair)?;
    }
    Ok(keys)
}
