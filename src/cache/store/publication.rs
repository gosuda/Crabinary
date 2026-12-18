use std::io;
use std::path::Path;

use rustix::fs::{CWD, FlockOperation, RenameFlags};
use rustix::io::Errno;

use super::{
    CachePublishStatus, CrabinaryError, Disputes, GenerationManifest, ManifestPin, PublishOutcome,
    ReadOutcome, SnapshotHash, StagedGeneration, artifact_failure, conflict, ensure_private_dir,
    entries, invalid, load_manifest, lock, lock_current, manifest_metadata, open_immutable,
    open_lock_file, reader_path, replace, sync_parent, unique_dir, validate_manifest, verify_blob,
    write_synced_readonly_file,
};

enum PublishError {
    Required(CrabinaryError),
    Write(CrabinaryError),
}

impl From<CrabinaryError> for PublishError {
    fn from(error: CrabinaryError) -> Self {
        Self::Required(error)
    }
}

impl PublishError {
    fn into_error(self) -> CrabinaryError {
        match self {
            Self::Required(error) | Self::Write(error) => error,
        }
    }
}

impl StagedGeneration<'_> {
    /// Checks outputs and predecessors, promotes blobs and rechecks disk inputs under exclusion.
    /// The callback must not reenter the store. A lease prevents replacement, not comparison.
    ///
    /// # Errors
    /// Rejects incomplete or corrupt outputs, I/O failures and deterministic conflicts.
    /// An uncontested leased generation returns `WouldBlock` rather than waiting for its reader.
    pub fn commit(
        self,
        manifest: &GenerationManifest,
        recheck_inputs: impl FnOnce() -> Result<bool, CrabinaryError>,
    ) -> Result<PublishOutcome, CrabinaryError> {
        self.publish(manifest, recheck_inputs)
            .map_err(PublishError::into_error)
    }

    /// Only a cache write failure after all requested outputs succeeded can become a warning.
    ///
    /// # Errors
    /// Propagates mandatory-output, input recheck, validation and conflict failures.
    pub fn commit_or_degrade(
        self,
        manifest: &GenerationManifest,
        requested_outputs_ok: bool,
        recheck_inputs: impl FnOnce() -> Result<bool, CrabinaryError>,
    ) -> Result<CachePublishStatus, CrabinaryError> {
        if !requested_outputs_ok {
            return Err(CrabinaryError::io(
                "mandatory output unavailable",
                io::ErrorKind::NotFound.into(),
            ));
        }
        match self.publish(manifest, recheck_inputs) {
            Ok(outcome) => Ok(CachePublishStatus::Cached(outcome)),
            Err(PublishError::Write(err @ CrabinaryError::Io { .. })) => {
                Ok(CachePublishStatus::DegradedWarning {
                    warning: format!("cache write failed after target outputs succeeded: {err}"),
                })
            }
            Err(err) => Err(err.into_error()),
        }
    }

    fn publish(
        &self,
        manifest: &GenerationManifest,
        recheck_inputs: impl FnOnce() -> Result<bool, CrabinaryError>,
    ) -> Result<PublishOutcome, PublishError> {
        if validate_manifest(manifest).is_err() || !self.request.matches(manifest) {
            return Err(invalid("generation is incomplete or disagrees with its plan").into());
        }
        let k1 = manifest.k1;
        let gen_key = manifest.generation_key();
        let _transaction = self.store.transaction(FlockOperation::LockExclusive)?;
        self.request.verify_predecessors(&mut Disputes::default())?;
        self.verify_outputs(manifest)?;
        let lock_path = self.store.lock_path(k1, gen_key);
        let writer = open_lock_file(&lock_path).map_err(PublishError::Write)?;
        let exclusive = match rustix::fs::flock(&writer, FlockOperation::NonBlockingLockExclusive) {
            Ok(()) => Ok(()),
            Err(Errno::WOULDBLOCK) => Err(CrabinaryError::io_path(
                "generation still leased",
                &lock_path,
                Errno::WOULDBLOCK.into(),
            )),
            Err(err) => {
                return Err(
                    CrabinaryError::io_path("lock generation", lock_path, err.into()).into(),
                );
            }
        };
        let tmp = self.staging_dir.join("manifest.tmp");
        let bytes = manifest.to_bytes()?;
        write_synced_readonly_file(&tmp, &bytes).map_err(PublishError::Write)?;
        let pin = ManifestPin::new(open_immutable(&tmp, gen_key)?, &bytes);
        drop(bytes);
        self.promote()?;
        sync_parent(&tmp).map_err(PublishError::Write)?;
        let plan = self.store.generation_dir(k1);
        let live = entries(&plan)?;
        if !recheck_inputs()? {
            return Ok(PublishOutcome::InputMutatedNotPublished);
        }
        if !lock_current(&writer, &lock_path)? || !pin.current(&tmp)? {
            return Err(invalid("staged publication or writer lock changed during recheck").into());
        }
        let mut disputes = Disputes::default();
        disputes.index(self.store, k1, live)?;
        self.request.verify_predecessors(&mut disputes)?;
        self.store.verify_artifacts(manifest)?;
        if disputes.disputed(self.store, k1, gen_key)? {
            return Err(CrabinaryError::CacheConflict {
                key: format!("{k1}/{gen_key}"),
                detail: "publication awaiting conflict retirement".to_owned(),
            }
            .into());
        }
        self.install(manifest, exclusive, &pin)
    }

    fn install(
        &self,
        manifest: &GenerationManifest,
        exclusive: Result<(), CrabinaryError>,
        pin: &ManifestPin,
    ) -> Result<PublishOutcome, PublishError> {
        let k1 = manifest.k1;
        let gen_key = manifest.generation_key();
        let dst = self.store.manifest_path(k1, gen_key);
        let tmp = self.staging_dir.join("manifest.tmp");
        let install = || rustix::fs::renameat_with(CWD, &tmp, CWD, &dst, RenameFlags::NOREPLACE);
        let write_error = |err: Errno| {
            PublishError::Write(CrabinaryError::io_path(
                "publish generation",
                &dst,
                err.into(),
            ))
        };
        if exclusive.is_ok() {
            match install() {
                Ok(()) => {
                    sync_parent(&dst).map_err(PublishError::Write)?;
                    return Ok(PublishOutcome::Published { k1, gen_key });
                }
                Err(Errno::EXIST) => {}
                Err(err) => return Err(write_error(err)),
            }
        }
        let repair = |exclusive: Result<(), CrabinaryError>| -> Result<_, PublishError> {
            exclusive?;
            self.store.isolate_rejected(k1, gen_key, &dst)?;
            install().map_err(write_error)?;
            sync_parent(&dst).map_err(PublishError::Write)?;
            Ok(PublishOutcome::Published { k1, gen_key })
        };
        let ReadOutcome::Stored((mut existing, original)) = load_manifest(&dst, k1, gen_key, None)?
        else {
            return repair(exclusive);
        };
        if self.request.matches(&existing)
            && existing.deterministic_outputs_digest() == manifest.deterministic_outputs_digest()
            && let Some(enriched) = merge_optional(&mut existing, manifest)
        {
            if let Err(error) = self.store.verify_artifacts(&existing) {
                artifact_failure(error)?;
                self.store.verify_artifacts(manifest)?;
                return repair(exclusive);
            }
            exclusive?;
            if enriched {
                self.install_enriched(&dst, &original, &existing)?;
                return Ok(PublishOutcome::Published { k1, gen_key });
            }
            sync_parent(&dst).map_err(PublishError::Write)?;
            return Ok(PublishOutcome::AlreadyPublished { k1, gen_key });
        }
        self.isolate_conflict(gen_key, &original, pin)
    }

    /// The merged manifest covers every stored output of the original. Move only that
    /// publication's idle witness, and only once its replacement is durable.
    fn install_enriched(
        &self,
        dst: &Path,
        original: &ManifestPin,
        existing: &GenerationManifest,
    ) -> Result<(), PublishError> {
        let prior = reader_path(dst, original.digest);
        let reader = manifest_metadata(&prior)?
            .map(|_| lock(&prior, FlockOperation::NonBlockingLockExclusive))
            .transpose()?;
        let merged = self.staging_dir.join("enriched.manifest");
        let bytes = existing.to_bytes()?;
        write_synced_readonly_file(&merged, &bytes).map_err(PublishError::Write)?;
        sync_parent(&merged).map_err(PublishError::Write)?;
        replace(&merged, dst).map_err(PublishError::Write)?;
        if let Some(reader) = reader {
            if !lock_current(&reader, &prior)? {
                return Err(invalid("generation reader changed during enrichment").into());
            }
            let next = reader_path(dst, SnapshotHash::hash_bytes(&bytes));
            match rustix::fs::renameat_with(CWD, &prior, CWD, &next, RenameFlags::NOREPLACE) {
                Err(Errno::EXIST) => {
                    open_lock_file(&next)?;
                    std::fs::remove_file(&prior)
                }
                result => result.map_err(io::Error::from),
            }
            .map_err(|err| CrabinaryError::io_path("transfer generation reader", &prior, err))
            .map_err(PublishError::Write)?;
            sync_parent(&next).map_err(PublishError::Write)?;
        }
        Ok(())
    }

    fn verify_outputs(&self, manifest: &GenerationManifest) -> Result<(), CrabinaryError> {
        for blob in &self.staged_blobs {
            if !manifest
                .artifacts
                .iter()
                .any(|a| !a.optional_omitted && a.blob_digest == blob.digest)
            {
                return Err(invalid("staged output is absent from the manifest"));
            }
            verify_blob(&blob.temp_path, blob.digest, blob.byte_len)?;
        }
        for entry in manifest.artifacts.iter().filter(|a| !a.optional_omitted) {
            if let Some(staged) = self
                .staged_blobs
                .iter()
                .find(|b| b.digest == entry.blob_digest)
            {
                if staged.byte_len != entry.byte_len {
                    return Err(invalid("staged blob length does not match manifest"));
                }
            } else {
                self.store.verify_artifact(entry)?;
            }
        }
        Ok(())
    }

    fn promote(&self) -> Result<(), PublishError> {
        for blob in &self.staged_blobs {
            let path = self.store.blob_path(blob.digest);
            if let Some(dir) = path.parent() {
                ensure_private_dir(dir).map_err(PublishError::Write)?;
            }
            match rustix::fs::renameat_with(
                CWD,
                &blob.temp_path,
                CWD,
                &path,
                RenameFlags::NOREPLACE,
            ) {
                Ok(()) => sync_parent(&path).map_err(PublishError::Write)?,
                Err(Errno::EXIST) => match verify_blob(&path, blob.digest, blob.byte_len) {
                    Ok(_) => {}
                    Err(CrabinaryError::CacheCorrupt { .. }) => {
                        replace(&blob.temp_path, &path).map_err(PublishError::Write)?;
                    }
                    Err(err) => return Err(err.into()),
                },
                Err(err) => {
                    return Err(PublishError::Write(CrabinaryError::io_path(
                        "promote blob",
                        path,
                        err.into(),
                    )));
                }
            }
        }
        Ok(())
    }

    /// GC can recover a disputed pair as soon as it enters the generation directory. Keep both
    /// manifests in staging until a single rename can expose them together.
    fn isolate_conflict(
        &self,
        gen_key: SnapshotHash,
        old: &ManifestPin,
        incoming: &ManifestPin,
    ) -> Result<PublishOutcome, PublishError> {
        let k1 = self.request.k1;
        let dst = self.store.manifest_path(k1, gen_key);
        let prepared = unique_dir(&self.staging_dir, gen_key)?;
        std::fs::hard_link(&dst, prepared.join("existing.manifest"))
            .map_err(|err| CrabinaryError::io_path("pin disputed manifest", &dst, err))?;
        replace(
            &self.staging_dir.join("manifest.tmp"),
            &prepared.join("incoming.manifest"),
        )?;
        let pair = conflict::seal(&prepared, &self.store.generation_dir(k1), old, incoming)?;
        let isolated = self.store.archive_conflict(k1, gen_key, &pair)?;
        Err(CrabinaryError::CacheConflict {
            key: format!("{k1}/{gen_key}"),
            detail: format!(
                "different deterministic outputs isolated under {}",
                isolated.display()
            ),
        }
        .into())
    }
}

fn merge_optional(
    existing: &mut GenerationManifest,
    incoming: &GenerationManifest,
) -> Option<bool> {
    let mut enriched = false;
    for admitted in incoming
        .artifacts
        .iter()
        .filter(|a| !a.mandatory && !a.optional_omitted)
    {
        match existing
            .artifacts
            .iter_mut()
            .find(|a| a.logical_path == admitted.logical_path)
        {
            Some(old) if old.optional_omitted => old.clone_from(admitted),
            Some(old) if old == admitted => continue,
            Some(_) => return None,
            None => existing.artifacts.push(admitted.clone()),
        }
        enriched = true;
    }
    Some(enriched)
}
