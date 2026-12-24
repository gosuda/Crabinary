//! The shared candidate executions of a gate run (Promotion and revocation
//! rule 13).

use std::io::Write;
use std::os::unix::ffi::OsStrExt;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{LazyLock, Mutex};

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use serde::{Deserialize, Serialize};

use super::{Candidate, Tools};
use crate::failure::{Failure, read};
use crate::manifest::{Case, Kind};
use crate::run::{Lane, Outcome, Pair};

/// The object of one execution. The tested capability is not part of it, so
/// each capability of the permitted set can use the execution. The pin, the
/// corpus manifest, both executable digests, the forced lanes, the invocation
/// and the digest of the scrubbed environment are part of it, so a changed
/// input is a different object and never reuses an earlier result.
#[derive(Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Key {
    id: String,
    digest: Digest,
    lock: Option<Digest>,
    owner: String,
    permitted: Vec<Capability>,
    pin: Digest,
    corpus: Digest,
    gate: Digest,
    role: Digest,
    reference_lane: String,
    candidate_lane: String,
    invocation: String,
    env: Digest,
}

#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct ResultFile {
    key: Key,
    reference: Outcome,
    candidate: Outcome,
}

/// The shared executions of one gate run.
pub(super) struct Shared<'a> {
    directory: &'a Path,
    key: Key,
    name: String,
}

fn file_digest(path: &Path) -> Digest {
    std::fs::read(path).map_or_else(
        |_| Digest::of(path.as_os_str().as_bytes()),
        |bytes| Digest::of(&bytes),
    )
}

fn pin_digest() -> Digest {
    static PIN: LazyLock<Digest> = LazyLock::new(|| {
        crate::pin::current().map_or_else(|_| Digest::of(b""), receipt::keys::Pin::digest)
    });
    *PIN
}

/// The names and bytes of the JSON files of the manifest directory, whatever
/// the manifest is called. The scratch grant table is an output of the run.
fn json_digest(corpus: &Path) -> Result<Digest, Failure> {
    let mut files = std::fs::read_dir(corpus)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|error| Failure::at(corpus, error))?;
    files.retain(|path| {
        path.extension()
            .is_some_and(|extension| extension == "json")
            && path.file_name().is_some_and(|name| name != "grants.json")
    });
    files.sort();
    let mut bytes = Vec::new();
    for path in &files {
        bytes.extend_from_slice(path.as_os_str().as_bytes());
        bytes.push(0);
        bytes.extend_from_slice(Digest::of(&read(path)?).to_hex().as_bytes());
    }
    Ok(Digest::of(&bytes))
}

fn corpus_digest(corpus: &Path) -> Result<Digest, Failure> {
    static CACHE: Mutex<Option<(PathBuf, Digest)>> = Mutex::new(None);
    {
        let cache = CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((known, value)) = cache.as_ref()
            && known == corpus
        {
            return Ok(*value);
        }
    }
    let digest = json_digest(corpus)?;
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *cache = Some((corpus.to_path_buf(), digest));
    Ok(digest)
}

fn gate_digest() -> Digest {
    static GATE: LazyLock<Digest> = LazyLock::new(|| match std::env::current_exe() {
        Ok(path) => file_digest(&path),
        Err(_) => Digest::of(b"gate"),
    });
    *GATE
}

fn role_digest(role: &Path) -> Digest {
    static CACHE: Mutex<Option<(PathBuf, Digest)>> = Mutex::new(None);
    {
        let cache = CACHE
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some((known, value)) = cache.as_ref()
            && known == role
        {
            return *value;
        }
    }
    let digest = file_digest(role);
    let mut cache = CACHE
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner);
    *cache = Some((role.to_path_buf(), digest));
    digest
}

fn env_digest() -> Digest {
    let scrubbed = |name: &std::ffi::OsString| {
        super::CONTROL
            .iter()
            .chain(&super::EXECUTION)
            .any(|entry| name.to_str() == Some(*entry))
    };
    let mut entries: Vec<(Vec<u8>, Vec<u8>)> = std::env::vars_os()
        .filter(|(name, _)| !scrubbed(name))
        .map(|(name, value)| {
            (
                name.as_os_str().as_bytes().to_vec(),
                value.as_os_str().as_bytes().to_vec(),
            )
        })
        .collect();
    entries.sort();
    let mut bytes = Vec::new();
    for (name, value) in &entries {
        bytes.extend_from_slice(name);
        bytes.push(0);
        bytes.extend_from_slice(value);
        bytes.push(0);
    }
    Digest::of(&bytes)
}

fn invocation(case: &Case) -> String {
    match case.kind {
        Kind::Generated => {
            super::seed(case).map_or_else(|_| case.id.clone(), |seed| format!("generated:{seed}"))
        }
        Kind::Crate => "crate".to_owned(),
        other => format!("{other:?}"),
    }
}

impl<'a> Shared<'a> {
    /// The result of `case` below `directory`. A withheld-capability control
    /// is its own execution, so it gets none.
    pub(super) fn of(
        case: &Case,
        candidate: &Candidate<'_>,
        tools: &Tools,
        directory: Option<&'a Path>,
    ) -> Result<Option<Shared<'a>>, Failure> {
        let Some(directory) = directory.filter(|_| candidate.permitted.contains(candidate.tested))
        else {
            return Ok(None);
        };
        let mut permitted = candidate.permitted.to_vec();
        permitted.sort_unstable();
        permitted.dedup();
        let key = Key {
            id: case.id.clone(),
            digest: case.digest,
            lock: case.lock_digest,
            owner: format!("{:?}", candidate.tested.owner()),
            permitted,
            pin: pin_digest(),
            corpus: corpus_digest(candidate.corpus)?,
            gate: gate_digest(),
            role: role_digest(&tools.role),
            reference_lane: format!("{:?}", Lane::ReferenceCode),
            candidate_lane: format!("{:?}", Lane::ProductCode),
            invocation: invocation(case),
            env: env_digest(),
        };
        let bytes = canonical::to_vec(&key).map_err(|error| Failure::tool(error.to_string()))?;
        Ok(Some(Shared {
            directory,
            name: Digest::of(&bytes).to_hex(),
            key,
        }))
    }

    /// The execution that the directory holds for this object.
    pub(super) fn load(&self) -> Result<Option<Pair>, Failure> {
        let path = self.directory.join(&self.name);
        if !path.exists() {
            return Ok(None);
        }
        let file: ResultFile =
            canonical::from_slice(&read(&path)?).map_err(|error| Failure::at(&path, error))?;
        if file.key != self.key {
            return Err(Failure::at(&path, "the result holds another object"));
        }
        Ok(Some(Pair {
            id: self.key.id.clone(),
            reference: file.reference,
            candidate: file.candidate,
        }))
    }

    /// Stores the execution by a temporary name, one sync of the file, one
    /// rename and one sync of the directory. A failed store removes only its
    /// own temporary file.
    pub(super) fn store(self, reference: &Outcome, product: &Outcome) -> Result<(), Failure> {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let file = ResultFile {
            key: self.key.clone(),
            reference: reference.clone(),
            candidate: product.clone(),
        };
        let path = self.directory.join(&self.name);
        let temporary = self.directory.join(format!(
            ".{}.tmp-{}-{}",
            self.name,
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let bytes = canonical::to_vec(&file).map_err(|error| Failure::at(&path, error))?;
        let stored = self.write(&temporary, &path, &bytes);
        if stored.is_err() {
            let _ = std::fs::remove_file(&temporary);
        }
        stored
    }

    fn write(&self, temporary: &Path, path: &Path, bytes: &[u8]) -> Result<(), Failure> {
        let mut file =
            std::fs::File::create(temporary).map_err(|error| Failure::at(path, error))?;
        file.write_all(bytes)
            .and_then(|()| file.sync_all())
            .map_err(|error| Failure::at(path, error))?;
        drop(file);
        std::fs::rename(temporary, path).map_err(|error| Failure::at(path, error))?;
        std::fs::File::open(self.directory)
            .and_then(|directory| directory.sync_all())
            .map_err(|error| Failure::at(path, error))
    }
}
