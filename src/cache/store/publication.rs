use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};

use rustix::fs::{CWD, FlockOperation, RenameFlags};
use rustix::io::Errno;

use super::files::StoreLock;
use super::{
    CachePublishStatus, CrabinaryError, Disputes, GenerationManifest, GenerationStore, ManifestPin,
    PublishOutcome, ReadOutcome, SnapshotHash, StagedGeneration, artifact_failure,
    check_private_dir, conflict, ensure_private_dir, entries, invalid, load_manifest, lock,
    lock_current, manifest_metadata, open_immutable, open_lock_file, reader_path, replace,
    same_file, sync_parent, unique_dir, validate_manifest, verify_blob, write_synced_readonly_file,
};

pub(super) enum EnrichmentRecovery {
    Original,
    Transferred(SnapshotHash, [Option<SnapshotHash>; 3]),
    Pending(Box<PendingEnrichment>),
}

pub(super) struct PendingEnrichment {
    pub(super) successor: GenerationManifest,
    pin: ManifestPin,
    proposed: PathBuf,
    prior: SnapshotHash,
    intermediate: Option<(SnapshotHash, bool)>,
    covered: bool,
    omission: Option<(GenerationManifest, ManifestPin)>,
    covering: Option<(GenerationManifest, ManifestPin, bool)>,
}

pub(super) enum PublishError {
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
        if manifest_metadata(&dst.with_extension("enrich"))?.is_some()
            && let EnrichmentRecovery::Pending(pending) =
                self.store.recover_enrichment(k1, gen_key, Some(manifest))?
        {
            return pending.install(self, manifest, pin, exclusive);
        }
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
        if let Some(enriched) = self.merge_compatible(&mut existing, manifest) {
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

    fn merge_compatible(
        &self,
        existing: &mut GenerationManifest,
        incoming: &GenerationManifest,
    ) -> Option<bool> {
        if !self.request.matches(existing)
            || existing.deterministic_outputs_digest() != incoming.deterministic_outputs_digest()
        {
            return None;
        }
        merge_optional(existing, incoming)
    }
    /// Pin both sides before replacing a publication with an idle digest witness.
    /// The directory rename makes the evidence visible as a unit, never half a pair.
    fn install_enriched(
        &self,
        dst: &Path,
        original: &ManifestPin,
        existing: &GenerationManifest,
    ) -> Result<(), PublishError> {
        let prior = reader_path(dst, original.digest);
        let reader = idle_reader(&prior)?;
        let merged = self.staging_dir.join("enriched.manifest");
        let bytes = existing.to_bytes()?;
        write_synced_readonly_file(&merged, &bytes).map_err(PublishError::Write)?;
        sync_parent(&merged).map_err(PublishError::Write)?;
        let Some(reader) = reader else {
            return replace(&merged, dst).map_err(PublishError::Write);
        };
        let key = existing.generation_key();
        let next = ManifestPin::new(open_immutable(&merged, key)?, &bytes);
        let prepared = unique_dir(&self.staging_dir, key)?;
        let previous = prepared.join("previous");
        let successor = prepared.join(conflict::fingerprint(original, &next)?.to_string());
        fs::hard_link(dst, &previous)
            .and_then(|()| fs::hard_link(&merged, &successor))
            .map_err(|err| CrabinaryError::io_path("pin enrichment", dst, err))
            .map_err(PublishError::Write)?;
        sync_parent(&previous).map_err(PublishError::Write)?;
        conflict::install_directory(&prepared, &dst.with_extension("enrich"))
            .map_err(PublishError::Write)?;
        if !same_file(&original.file, dst)? {
            return Err(invalid("publication changed during enrichment").into());
        }
        replace(&merged, dst).map_err(PublishError::Write)?;
        if !same_file(&next.file, dst)? {
            return Err(invalid("enriched publication changed during transfer").into());
        }
        transfer_reader(dst, &prior, Some(&reader), next.digest)?;
        self.store
            .retire_enrichment(dst, key)
            .map_err(PublishError::Write)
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

impl PendingEnrichment {
    fn install(
        &self,
        staged: &StagedGeneration<'_>,
        manifest: &GenerationManifest,
        pin: &ManifestPin,
        exclusive: Result<(), CrabinaryError>,
    ) -> Result<PublishOutcome, PublishError> {
        let dst = staged
            .store
            .manifest_path(manifest.k1, manifest.generation_key());
        let installed = if let Some((record, pin)) = &self.omission {
            Some((record, pin))
        } else {
            self.installed(&dst)?
        };
        if let Some((existing, original)) = installed {
            let mut probe = existing.clone();
            if staged.merge_compatible(&mut probe, manifest).is_none() {
                return staged.isolate_conflict(manifest.generation_key(), original, pin);
            }
            if self.omission.is_some() && probe == self.successor && pin.digest != self.pin.digest {
                exclusive?;
                staged.store.verify_artifacts(&self.successor)?;
                return self.replace_pending(staged, &self.successor, &self.pin, &dst);
            }
        }
        exclusive?;
        self.replace_pending(staged, manifest, pin, &dst)
    }

    fn replace_pending(
        &self,
        staged: &StagedGeneration<'_>,
        manifest: &GenerationManifest,
        pin: &ManifestPin,
        dst: &Path,
    ) -> Result<PublishOutcome, PublishError> {
        let k1 = manifest.k1;
        let gen_key = manifest.generation_key();
        let store = staged.store;
        let exact = pin.digest == self.pin.digest;
        let (installed, outcome) = if exact {
            self.restore(staged, dst)?;
            (&self.pin, PublishOutcome::Published { k1, gen_key })
        } else if let Some(omission) = &self.omission {
            self.install_pending(staged, manifest, pin, omission)?
        } else {
            if matches!(self.intermediate, Some((_, false)))
                || self
                    .covering
                    .as_ref()
                    .is_some_and(|(record, _, _)| !covers_outputs(record, manifest))
            {
                return Err(invalid("replacement omits recorded covering outputs").into());
            }
            if !omission_of(manifest.clone(), &self.successor) {
                return Err(CrabinaryError::CacheCorrupt {
                    digest: gen_key.to_string(),
                    detail: "replacement does not match pending enrichment".to_owned(),
                }
                .into());
            }
            self.install_omission(staged, dst, pin)?;
            (pin, PublishOutcome::Published { k1, gen_key })
        };
        if !installed.current(dst)? {
            return Err(invalid("replacement changed during enrichment recovery").into());
        }
        if exact || self.covered {
            let transfer_prior = !exact
                || self
                    .omission
                    .as_ref()
                    .is_none_or(|(_, current)| current.digest != self.prior);
            self.transfer_witnesses(dst, installed.digest, transfer_prior.then_some(self.prior))?;
            store
                .retire_enrichment(dst, gen_key)
                .map_err(PublishError::Write)?;
        }
        Ok(outcome)
    }

    fn install_pending<'a>(
        &self,
        staged: &StagedGeneration<'_>,
        manifest: &GenerationManifest,
        pin: &'a ManifestPin,
        omission: &'a (GenerationManifest, ManifestPin),
    ) -> Result<(&'a ManifestPin, PublishOutcome), PublishError> {
        let (omitted, current) = omission;
        let k1 = manifest.k1;
        let gen_key = manifest.generation_key();
        let dst = staged.store.manifest_path(k1, gen_key);
        if current.digest == pin.digest {
            if let Some((_, recorded, _)) = &self.covering
                && (recorded.digest != pin.digest || !recorded.current(&dst)?)
            {
                return Err(invalid("covering replacement changed during repair").into());
            }
            sync_parent(&dst).map_err(PublishError::Write)?;
            return Ok((current, PublishOutcome::AlreadyPublished { k1, gen_key }));
        }
        if !covers_outputs(omitted, manifest) || !omission_of(manifest.clone(), &self.successor) {
            return Err(invalid("replacement differs from pending omission").into());
        }
        if let Some((_, recorded, _)) = &self.covering
            && recorded.digest != pin.digest
            && (!self.covered || !recorded.current(&dst)?)
        {
            return Err(invalid("covering replacement changed during repair").into());
        }
        self.install_covering(staged, &dst, current, pin)?;
        transfer_idle_reader(&dst, current.digest, pin.digest)?;
        Ok((pin, PublishOutcome::Published { k1, gen_key }))
    }

    fn installed(
        &self,
        dst: &Path,
    ) -> Result<Option<(&GenerationManifest, &ManifestPin)>, CrabinaryError> {
        if same_file(&self.pin.file, dst)? {
            return Ok(Some((&self.successor, &self.pin)));
        }
        if let Some((record, pin, true)) = &self.covering
            && pin.current(dst)?
        {
            return Ok(Some((record, pin)));
        }
        Ok(None)
    }

    fn transfer_witnesses(
        &self,
        dst: &Path,
        next: SnapshotHash,
        prior: Option<SnapshotHash>,
    ) -> Result<[Option<SnapshotHash>; 3], CrabinaryError> {
        let witnesses = [
            prior,
            self.intermediate.map(|(digest, _)| digest),
            self.covering.as_ref().map(|(_, pin, _)| pin.digest),
        ];
        for digest in witnesses.into_iter().flatten() {
            transfer_idle_reader(dst, digest, next)?;
        }
        Ok(witnesses)
    }

    fn reconcile_omission(&self, dst: &Path, current: &ManifestPin) -> Result<(), CrabinaryError> {
        let Some((mid, _)) = self
            .intermediate
            .filter(|(digest, _)| *digest != current.digest)
        else {
            return Ok(());
        };
        if !current.current(dst)? {
            return Err(invalid("omission changed during enrichment recovery"));
        }
        if let Some((_, recorded, _)) = &self.covering
            && (recorded.digest != current.digest || !recorded.current(dst)?)
        {
            return Err(invalid("covering replacement changed during repair"));
        }
        transfer_idle_reader(dst, mid, current.digest)
    }

    fn restore(&self, staged: &StagedGeneration<'_>, dst: &Path) -> Result<(), PublishError> {
        let link = |path: &Path| {
            fs::hard_link(&self.proposed, path)
                .map_err(|err| CrabinaryError::io_path("restore enriched generation", path, err))
                .map_err(PublishError::Write)
        };
        if let Some((_, current)) = &self.omission {
            self.reconcile_omission(dst, current)?;
            let prior = reader_path(dst, current.digest);
            let reader = idle_reader(&prior)?;
            let restored = staged.staging_dir.join("restored.manifest");
            link(&restored)?;
            if !current.current(dst)? {
                return Err(invalid("omission changed during enrichment recovery").into());
            }
            let witness = staged.staging_dir.join("omission.witness");
            fs::hard_link(dst, &witness)
                .map_err(|err| CrabinaryError::io_path("pin omission witness", dst, err))
                .map_err(PublishError::Write)?;
            replace(&witness, &dst.with_extension("enrich").join("omission"))
                .map_err(PublishError::Write)?;
            replace(&restored, dst).map_err(PublishError::Write)?;
            if !self.pin.current(dst)? {
                return Err(invalid("restored enrichment changed during transfer").into());
            }
            transfer_reader(dst, &prior, reader.as_deref(), self.pin.digest)
        } else {
            link(dst)?;
            sync_parent(dst).map_err(PublishError::Write)
        }
    }

    fn install_omission(
        &self,
        staged: &StagedGeneration<'_>,
        dst: &Path,
        incoming: &ManifestPin,
    ) -> Result<(), PublishError> {
        let store = staged.store;
        let k1 = self.successor.k1;
        let key = self.successor.generation_key();
        let _reader = idle_reader(&reader_path(dst, self.pin.digest))?;
        if let Some((_, recorded, _)) = &self.covering {
            if recorded.digest != incoming.digest {
                return Err(invalid("covering replacement changed during repair").into());
            }
            self.pin_covering_target(staged, dst, incoming)?;
        }
        if manifest_metadata(dst)?.is_some() {
            if !self.pin.current(dst)? {
                return Err(invalid("damaged enrichment changed during repair").into());
            }
            store.isolate_rejected(k1, key, dst)?;
        } else {
            let Err(error) = store.verify_artifacts(&self.successor) else {
                return Err(CrabinaryError::CacheCorrupt {
                    digest: key.to_string(),
                    detail: "missing intact enrichment requires exact repair".to_owned(),
                }
                .into());
            };
            artifact_failure(error)?;
        }
        let tmp = staged.staging_dir.join("manifest.tmp");
        rustix::fs::renameat_with(CWD, &tmp, CWD, dst, RenameFlags::NOREPLACE)
            .map_err(|err| CrabinaryError::io_path("publish generation", dst, err.into()))
            .map_err(PublishError::Write)?;
        sync_parent(dst).map_err(PublishError::Write)
    }

    pub(super) fn install_covering(
        &self,
        staged: &StagedGeneration<'_>,
        dst: &Path,
        current: &ManifestPin,
        incoming: &ManifestPin,
    ) -> Result<(), PublishError> {
        let _reader = idle_reader(&reader_path(dst, current.digest))?;
        if manifest_metadata(dst)?.is_none() || !current.current(dst)? {
            return Err(invalid("pending omission changed during repair").into());
        }
        self.pin_omission_witness(staged, dst, current)?;
        self.pin_covering_target(staged, dst, incoming)?;
        replace(&staged.staging_dir.join("manifest.tmp"), dst).map_err(PublishError::Write)
    }

    fn pin_covering_target(
        &self,
        staged: &StagedGeneration<'_>,
        dst: &Path,
        incoming: &ManifestPin,
    ) -> Result<(), PublishError> {
        let covering = dst.with_extension("enrich").join("covering");
        match fs::hard_link(staged.staging_dir.join("manifest.tmp"), &covering) {
            Ok(()) => sync_parent(&covering).map_err(PublishError::Write),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => {
                let (_, recorded) = load_manifest(
                    &covering,
                    self.successor.k1,
                    self.successor.generation_key(),
                    None,
                )?
                .into_stored()
                .ok_or_else(|| invalid("recorded covering is not a manifest"))?;
                if !recorded.current(&covering)?
                    || (recorded.digest != incoming.digest && !recorded.current(dst)?)
                {
                    return Err(invalid("recorded covering changed during repair").into());
                }
                let retry = staged.staging_dir.join("covering.retry");
                fs::hard_link(staged.staging_dir.join("manifest.tmp"), &retry)
                    .map_err(|err| CrabinaryError::io_path("pin covering retry", &retry, err))
                    .map_err(PublishError::Write)?;
                sync_parent(&retry).map_err(PublishError::Write)?;
                replace(&retry, &covering).map_err(PublishError::Write)
            }
            Err(err) => {
                Err(CrabinaryError::io_path("record covering replacement", &covering, err).into())
            }
        }
    }

    fn pin_omission_witness(
        &self,
        staged: &StagedGeneration<'_>,
        dst: &Path,
        current: &ManifestPin,
    ) -> Result<(), PublishError> {
        let witness_path = dst.with_extension("enrich").join("omission");
        if manifest_metadata(&witness_path)?.is_some() {
            if current.current(&witness_path)? {
                return sync_parent(&witness_path).map_err(PublishError::Write);
            }
            let Some((_, recorded, _)) = &self.covering else {
                return Err(invalid("pending omission witness changed during repair").into());
            };
            if !recorded.current(dst)? {
                return Err(invalid("pending omission witness changed during repair").into());
            }
            self.reconcile_omission(dst, current)?;
        }
        let witness = staged.staging_dir.join("omission.witness");
        fs::hard_link(dst, &witness)
            .map_err(|err| CrabinaryError::io_path("pin omission witness", dst, err))
            .map_err(PublishError::Write)?;
        sync_parent(&witness).map_err(PublishError::Write)?;
        replace(&witness, &witness_path).map_err(PublishError::Write)
    }
}

fn idle_reader(path: &Path) -> Result<Option<StoreLock>, CrabinaryError> {
    manifest_metadata(path)?
        .map(|_| lock(path, FlockOperation::NonBlockingLockExclusive))
        .transpose()
}

fn transfer_idle_reader(
    dst: &Path,
    old: SnapshotHash,
    next: SnapshotHash,
) -> Result<(), CrabinaryError> {
    if old == next {
        return Ok(());
    }
    let prior = reader_path(dst, old);
    let reader = idle_reader(&prior)?;
    transfer_reader(dst, &prior, reader.as_deref(), next).map_err(PublishError::into_error)
}

fn transfer_reader(
    dst: &Path,
    prior: &Path,
    reader: Option<&File>,
    next: SnapshotHash,
) -> Result<(), PublishError> {
    let target = reader_path(dst, next);
    drop(open_lock_file(&target)?);
    sync_parent(&target).map_err(PublishError::Write)?;
    if let Some(reader) = reader {
        if !lock_current(reader, prior)? {
            return Err(invalid("generation reader changed during enrichment").into());
        }
        fs::remove_file(prior)
            .map_err(|err| CrabinaryError::io_path("retire generation reader", prior, err))
            .map_err(PublishError::Write)?;
        sync_parent(prior).map_err(PublishError::Write)?;
    }
    Ok(())
}

fn untraceable_enrichment(key: SnapshotHash) -> CrabinaryError {
    CrabinaryError::CacheCorrupt {
        digest: key.to_string(),
        detail: "untraceable generation enrichment".to_owned(),
    }
}

impl PendingEnrichment {
    fn load(
        pending: &Path,
        k1: SnapshotHash,
        key: SnapshotHash,
        replacement: Option<&GenerationManifest>,
    ) -> Result<(Self, ManifestPin), CrabinaryError> {
        check_private_dir(pending)?;
        let corrupt = || untraceable_enrichment(key);
        let previous = pending.join("previous");
        let witness_path = pending.join("omission");
        let covering_path = pending.join("covering");
        let mut proposed = None;
        for entry in entries(pending)? {
            let path = entry?.path();
            if path != previous
                && path != witness_path
                && path != covering_path
                && proposed.replace(path).is_some()
            {
                return Err(corrupt());
            }
        }
        let proposed = proposed.ok_or_else(corrupt)?;
        let (mut old, original) = load_manifest(&previous, k1, key, None)?
            .into_stored()
            .ok_or_else(corrupt)?;
        let (new, next) = load_manifest(&proposed, k1, key, None)?
            .into_stored()
            .ok_or_else(corrupt)?;
        let covered = replacement.is_some_and(|candidate| covers_outputs(&old, candidate));
        let mut witness = None;
        let intermediate = if manifest_metadata(&witness_path)?.is_some() {
            let (former, pin) = load_manifest(&witness_path, k1, key, None)?
                .into_stored()
                .ok_or_else(corrupt)?;
            if !omission_of(former.clone(), &new) {
                return Err(corrupt());
            }
            let covered = replacement.is_some_and(|candidate| covers_outputs(&former, candidate));
            witness = Some(former);
            Some((pin.digest, covered))
        } else {
            None
        };
        let covering = if manifest_metadata(&covering_path)?.is_some() {
            let former = witness.ok_or_else(corrupt)?;
            let (record, pin) = load_manifest(&covering_path, k1, key, None)?
                .into_stored()
                .ok_or_else(corrupt)?;
            if !omission_of(record.clone(), &new) || !covers_outputs(&former, &record) {
                return Err(corrupt());
            }
            let covers_previous = covers_outputs(&old, &record);
            Some((record, pin, covers_previous))
        } else {
            None
        };
        if proposed != pending.join(conflict::fingerprint(&original, &next)?.to_string())
            || merge_optional(&mut old, &new) != Some(true)
            || old != new
        {
            return Err(corrupt());
        }
        let enrichment = Self {
            successor: new,
            pin: next,
            proposed,
            prior: original.digest,
            intermediate,
            covered,
            omission: None,
            covering,
        };
        Ok((enrichment, original))
    }
}

impl GenerationStore {
    pub(super) fn retire_disputed_enrichment(
        &self,
        dst: &Path,
        publication: &GenerationManifest,
        digest: SnapshotHash,
    ) -> Result<(), CrabinaryError> {
        let key = publication.generation_key();
        let (pending, _) = PendingEnrichment::load(
            &dst.with_extension("enrich"),
            publication.k1,
            key,
            Some(publication),
        )?;
        if pending.covered {
            transfer_idle_reader(dst, pending.prior, digest)?;
        }
        if let Some((mid, true)) = pending.intermediate {
            transfer_idle_reader(dst, mid, digest)?;
        }
        if let Some((record, pin, _)) = pending.covering
            && covers_outputs(&record, publication)
        {
            transfer_idle_reader(dst, pin.digest, digest)?;
        }
        self.retire_enrichment(dst, key)
    }

    /// Under transaction exclusion, only the installed successor can retire the old witness.
    /// An interruption before the manifest rename leaves the original and its lease intact.
    pub(super) fn recover_enrichment(
        &self,
        k1: SnapshotHash,
        key: SnapshotHash,
        replacement: Option<&GenerationManifest>,
    ) -> Result<EnrichmentRecovery, CrabinaryError> {
        let dst = self.manifest_path(k1, key);
        let (mut pending, original) =
            PendingEnrichment::load(&dst.with_extension("enrich"), k1, key, replacement)?;
        if same_file(&original.file, &dst)? {
            self.retire_enrichment(&dst, key)?;
            return Ok(EnrichmentRecovery::Original);
        }
        if let Some((manifest, installed)) = pending.installed(&dst)? {
            if let Err(error) = self.verify_artifacts(manifest) {
                artifact_failure(error)?;
            } else {
                let digest = installed.digest;
                let witnesses = pending.transfer_witnesses(&dst, digest, Some(original.digest))?;
                self.retire_enrichment(&dst, key)?;
                return Ok(EnrichmentRecovery::Transferred(digest, witnesses));
            }
        } else if manifest_metadata(&dst)?.is_some() {
            let (current, pin) = load_manifest(&dst, k1, key, None)?
                .into_stored()
                .ok_or_else(|| untraceable_enrichment(key))?;
            if !omission_of(current.clone(), &pending.successor) {
                return Err(untraceable_enrichment(key));
            }
            pending.omission = Some((current, pin));
        }
        Ok(EnrichmentRecovery::Pending(Box::new(pending)))
    }

    pub(super) fn retire_enrichment(
        &self,
        dst: &Path,
        key: SnapshotHash,
    ) -> Result<(), CrabinaryError> {
        let spent = unique_dir(&self.root.join("staging"), key)?;
        let _cleanup = std::mem::DropGuard::new(&spent, |dir| {
            let _ = fs::remove_dir_all(dir);
        });
        conflict::install_directory(&dst.with_extension("enrich"), &spent.join("retired"))
    }
}

fn omission_of(mut candidate: GenerationManifest, successor: &GenerationManifest) -> bool {
    merge_optional(&mut candidate, successor) == Some(true) && candidate == *successor
}

fn covers_outputs(container: &GenerationManifest, candidate: &GenerationManifest) -> bool {
    container
        .artifacts
        .iter()
        .filter(|a| !a.optional_omitted)
        .all(|a| candidate.artifacts.contains(a))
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
