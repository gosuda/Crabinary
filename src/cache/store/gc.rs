use std::collections::{HashMap, HashSet};
use std::fs;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

use rustix::fs::FlockOperation;
use rustix::io::Errno;

use super::conflict::{Conflict, conflict_key, rejected};
use super::publication::EnrichmentRecovery;
use super::{
    CrabinaryError, GcReport, GenerationManifest, GenerationStore, SnapshotHash,
    StoredArtifactEntry, check_private_dir, entries, invalid, load_manifest, manifest_metadata,
    open_lock_file, reader_path, sync_parent,
};

type Candidate = (PathBuf, Vec<SnapshotHash>, Vec<StoredArtifactEntry>);

struct Reader {
    path: PathBuf,
    digest: SnapshotHash,
    active: bool,
}

#[derive(Default)]
struct Generation {
    readers: Vec<Reader>,
    unresolved: Option<Vec<SnapshotHash>>,
}

struct AbandonedGeneration {
    key: SnapshotHash,
    path: PathBuf,
    readers: Vec<Reader>,
    predecessors: Vec<SnapshotHash>,
}

#[derive(Default)]
struct Collection {
    archived: HashSet<SnapshotHash>,
    referenced: HashSet<SnapshotHash>,
    records: HashMap<SnapshotHash, Candidate>,
    reader_keys: HashSet<SnapshotHash>,
    unmatched: HashSet<(SnapshotHash, SnapshotHash)>,
    ambiguous_outputs: bool,
    expired: Vec<(SnapshotHash, PathBuf)>,
    blobs: HashSet<SnapshotHash>,
}

impl Collection {
    fn record_readers(
        &mut self,
        key: SnapshotHash,
        readers: Vec<Reader>,
        current: Option<SnapshotHash>,
    ) {
        if readers.is_empty() {
            return;
        }
        self.reader_keys.insert(key);
        for reader in readers {
            if Some(reader.digest) != current {
                self.unmatched.insert((key, reader.digest));
            }
            if !reader.active {
                self.expired.push((key, reader.path));
            }
        }
    }

    /// A predecessor key authenticates the lineage but not the output bytes. Keep its
    /// digest lease after the reader closes until no retained edge needs that identity.
    fn trace(&mut self, mut pending: Vec<SnapshotHash>) -> bool {
        for &key in &self.referenced {
            if !self.archived.contains(&key) || self.records.contains_key(&key) {
                pending.push(key);
            }
        }
        let mut traced = HashSet::new();
        while let Some(key) = pending.pop() {
            if !traced.insert(key) {
                continue;
            }
            let Some((_, predecessors, artifacts)) = self.records.remove(&key) else {
                return false;
            };
            self.referenced.extend(&predecessors);
            pending.extend(predecessors);
            mark_artifacts(&mut self.blobs, &artifacts);
        }
        self.expired
            .retain(|(key, _)| !self.referenced.contains(key));
        self.ambiguous_outputs |= !self.referenced.is_subset(&self.reader_keys)
            || self
                .unmatched
                .iter()
                .any(|(key, _)| self.referenced.contains(key));
        true
    }
}

impl GenerationStore {
    /// Collects obsolete unleased generations after tracing retained predecessor references.
    /// A missing lineage defers collection. An unverified reader or predecessor digest
    /// defers only blob removal.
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
        let mut abandoned = Vec::new();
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
            for (
                key,
                Generation {
                    readers,
                    unresolved,
                },
            ) in generation_keys(self, k1, &dir)?
            {
                let path = self.manifest_path(k1, key);
                let slot = self.lock_path(k1, key);
                let mut active_digests = readers
                    .iter()
                    .filter(|r| r.active)
                    .map(|r| r.digest)
                    .peekable();
                let active = active_digests.peek().is_some()
                    || (manifest_metadata(&slot)?.is_some() && lease_active(&slot)?);
                if active {
                    report.skipped_active_generations += 1;
                }
                let record = load_manifest(&path, k1, key, None)?.into_stored();
                let current = record.as_ref().map(|(_, pin)| pin.digest);
                if active && current.is_some_and(|digest| !active_digests.eq([digest])) {
                    live.ambiguous_outputs = true;
                }
                let obsolete = !active && record.as_ref().is_some_and(|(m, _)| is_obsolete(m));
                match unresolved {
                    Some(predecessors)
                        if obsolete
                            || (!active
                                && record.is_none()
                                && manifest_metadata(&path)?.is_none()) =>
                    {
                        abandoned.push(AbandonedGeneration {
                            key,
                            path: path.clone(),
                            readers,
                            predecessors,
                        });
                    }
                    Some(predecessors) => {
                        live.ambiguous_outputs = true;
                        live.referenced.extend(predecessors);
                    }
                    None => live.record_readers(key, readers, current),
                }
                let Some((manifest, _)) = record else {
                    if active {
                        defer_sweep = true;
                        continue;
                    }
                    if manifest_metadata(&path)?.is_some() {
                        rejected.push(path);
                    }
                    continue;
                };
                if !obsolete {
                    pending.push(key);
                }
                live.records.insert(
                    key,
                    (path, manifest.predecessor_generations, manifest.artifacts),
                );
            }
        }
        self.mark_conflicts(&mut live)?;
        if defer_sweep || !live.trace(pending) {
            self.sweep_blobs(None, &mut report)?;
            return Ok(report);
        }
        self.remove_obsolete(&mut live, rejected, abandoned, &mut report)?;
        Ok(report)
    }

    fn remove_obsolete(
        &self,
        live: &mut Collection,
        rejected: Vec<PathBuf>,
        abandoned: Vec<AbandonedGeneration>,
        report: &mut GcReport,
    ) -> Result<(), CrabinaryError> {
        for path in rejected.into_iter().chain(
            std::mem::take(&mut live.records)
                .into_values()
                .map(|(path, ..)| path),
        ) {
            fs::remove_file(&path)
                .map_err(|err| CrabinaryError::io_path("remove obsolete manifest", &path, err))?;
            sync_parent(&path)?;
            report.removed_generations += 1;
        }
        for AbandonedGeneration {
            key,
            path,
            readers,
            predecessors,
        } in abandoned
        {
            if live.referenced.contains(&key) {
                live.ambiguous_outputs = true;
                live.referenced.extend(predecessors);
                continue;
            }
            self.retire_enrichment(&path, key)?;
            live.expired
                .extend(readers.into_iter().map(|reader| (key, reader.path)));
        }
        for (_, path) in live.expired.drain(..) {
            fs::remove_file(&path).map_err(|err| {
                CrabinaryError::io_path("remove expired generation reader", &path, err)
            })?;
        }
        self.sweep_blobs((!live.ambiguous_outputs).then_some(&live.blobs), report)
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
        live.unmatched.remove(&(key, pair.publication_digest));
        live.referenced.extend(pair.old.predecessor_generations);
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

fn recover_readers(
    store: &GenerationStore,
    k1: SnapshotHash,
    key: SnapshotHash,
    generation: &mut Generation,
) -> Result<(), CrabinaryError> {
    let (next, witnesses) = match store.recover_enrichment(k1, key, None)? {
        EnrichmentRecovery::Original => return Ok(()),
        EnrichmentRecovery::Pending(pending) => {
            generation.unresolved = Some(pending.successor.predecessor_generations);
            return Ok(());
        }
        EnrichmentRecovery::Transferred(next, witnesses) => (next, witnesses),
    };
    let readers = &mut generation.readers;
    let dst = store.manifest_path(k1, key);
    readers.retain(|reader| reader.digest == next || !witnesses.contains(&Some(reader.digest)));
    let path = reader_path(&dst, next);
    if !readers.iter().any(|reader| reader.path == path) {
        readers.push(Reader {
            path,
            digest: next,
            active: false,
        });
    }
    Ok(())
}

fn record_lease(
    keys: &mut HashMap<SnapshotHash, Generation>,
    path: PathBuf,
) -> Result<(), CrabinaryError> {
    let (key, digest) = reader_identity(&path)?;
    let active = lease_active(&path)?;
    keys.entry(key).or_default().readers.push(Reader {
        path,
        digest,
        active,
    });
    Ok(())
}

fn archive_pending_pairs(
    store: &GenerationStore,
    k1: SnapshotHash,
    pairs: Vec<(SnapshotHash, PathBuf)>,
) -> Result<(), CrabinaryError> {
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
    Ok(())
}

fn generation_keys(
    store: &GenerationStore,
    k1: SnapshotHash,
    dir: &Path,
) -> Result<HashMap<SnapshotHash, Generation>, CrabinaryError> {
    let mut keys = HashMap::<_, Generation>::new();
    let mut pairs = Vec::new();
    let mut enrichments = Vec::new();
    for entry in entries(dir)? {
        let path = entry?.path();
        if let Some(key) = conflict_key(&path) {
            check_private_dir(&path)?;
            pairs.push((key, path));
            continue;
        }
        if path.extension().is_some_and(|ext| ext == "lease") {
            record_lease(&mut keys, path)?;
            continue;
        }
        let extension = path.extension().and_then(|s| s.to_str());
        if matches!(extension, Some("manifest" | "lock" | "enrich"))
            && let Some(key) = path
                .file_stem()
                .and_then(|s| s.to_str())
                .and_then(|s| SnapshotHash::from_hex(s).ok())
        {
            keys.entry(key).or_default();
            if extension == Some("enrich") {
                enrichments.push(key);
            }
        }
    }
    archive_pending_pairs(store, k1, pairs)?;
    let mut refresh_readers = false;
    for key in enrichments {
        if manifest_metadata(&store.manifest_path(k1, key).with_extension("enrich"))?.is_some() {
            recover_readers(store, k1, key, keys.entry(key).or_default())?;
        } else {
            refresh_readers = true;
        }
    }
    if refresh_readers {
        for generation in keys.values_mut() {
            generation.readers.clear();
        }
        for entry in entries(dir)? {
            let path = entry?.path();
            if path.extension().is_some_and(|ext| ext == "lease") {
                record_lease(&mut keys, path)?;
            }
        }
    }
    Ok(keys)
}
