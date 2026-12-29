//! The shared candidate executions of a gate run (Promotion and revocation
//! rule 13).

use std::io::Write;
use std::path::Path;
use std::sync::LazyLock;
use std::sync::atomic::{AtomicU64, Ordering};

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use serde::{Deserialize, Serialize};

use super::{Candidate, Tools};
use crate::failure::{Failure, read};
use crate::manifest::{Case, Kind};
use crate::run::{Lane, Outcome, Pair};

/// The tested capability is not part of the key, so each capability of the
/// permitted set can use the execution. A withheld control is never shared.
#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Key {
    id: String,
    digest: Digest,
    lock: Option<Digest>,
    owner: String,
    permitted: Vec<Capability>,
    pin: Digest,
    target: String,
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
struct ResultFile<K = Key, O = Outcome> {
    key: K,
    reference: O,
    candidate: O,
}

/// Inputs observed once per group of cases, not cached by mutable pathname.
pub(super) struct Inputs<'a> {
    directory: &'a Path,
    pin: Digest,
    corpus: Digest,
    gate: Digest,
    role: Digest,
    env: Digest,
}

/// The shared execution of one case.
pub(super) struct Shared<'a> {
    directory: &'a Path,
    key: Key,
    name: String,
}

fn file_digest(path: &Path) -> Result<Digest, Failure> {
    std::fs::File::open(path)
        .and_then(Digest::from_reader)
        .map_err(|error| Failure::at(path, error))
}

/// The names and bytes of the JSON files of the manifest directory, whatever
/// the manifest is called. The scratch grant table and the binding epoch map
/// are outputs of a gate run.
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
            && path
                .file_name()
                .is_some_and(|name| name != "grants.json" && name != "epochs.json")
    });
    files.sort_unstable();
    let mut bytes = Vec::new();
    for path in &files {
        bytes.extend_from_slice(path.as_os_str().as_encoded_bytes());
        bytes.push(0);
        bytes.extend_from_slice(file_digest(path)?.as_bytes());
    }
    Ok(Digest::of(&bytes))
}

fn env_digest() -> Digest {
    let scrubbed = |name: &std::ffi::OsString| {
        super::CONTROL
            .iter()
            .chain(&super::EXECUTION)
            .any(|entry| name.to_str() == Some(*entry))
    };
    let mut entries: Vec<_> = std::env::vars_os()
        .filter(|(name, _)| !scrubbed(name))
        .collect();
    entries.sort_unstable();
    let mut bytes = Vec::new();
    for (name, value) in entries {
        bytes.extend_from_slice(name.as_encoded_bytes());
        bytes.push(0);
        bytes.extend_from_slice(value.as_encoded_bytes());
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

impl<'a> Inputs<'a> {
    pub(super) fn new(
        tools: &Tools,
        candidate: &Candidate<'_>,
        results: Option<&'a Path>,
    ) -> Result<Option<Self>, Failure> {
        static GATE: LazyLock<Result<Digest, Failure>> = LazyLock::new(|| {
            let path = platform::process::current_executable()
                .map_err(|error| Failure::tool(format!("own executable: {error}")))?;
            file_digest(&path)
        });
        let Some(directory) = results.filter(|_| candidate.permitted.contains(candidate.tested))
        else {
            return Ok(None);
        };
        Ok(Some(Self {
            directory,
            pin: crate::pin::current()?.digest(),
            corpus: json_digest(candidate.corpus)?,
            gate: *GATE
                .as_ref()
                .map_err(|error| Failure::tool(&error.message))?,
            role: file_digest(&tools.role)?,
            env: env_digest(),
        }))
    }
}

impl<'a> Shared<'a> {
    pub(super) fn of(
        case: &Case,
        candidate: &Candidate<'_>,
        inputs: Option<&Inputs<'a>>,
    ) -> Result<Option<Shared<'a>>, Failure> {
        let Some(inputs) = inputs else {
            return Ok(None);
        };
        let key = Key {
            id: case.id.clone(),
            digest: case.digest,
            lock: case.lock_digest,
            owner: format!("{:?}", candidate.tested.owner()),
            permitted: candidate.permitted.to_vec(),
            pin: inputs.pin,
            target: receipt::grant::BOOTSTRAP_TARGET.to_owned(),
            corpus: inputs.corpus,
            gate: inputs.gate,
            role: inputs.role,
            reference_lane: format!("{:?}", Lane::ReferenceCode),
            candidate_lane: format!("{:?}", Lane::ProductCode),
            invocation: invocation(case),
            env: inputs.env,
        };
        let bytes = canonical::to_vec(&key).map_err(|error| Failure::tool(error.to_string()))?;
        Ok(Some(Shared {
            directory: inputs.directory,
            name: Digest::of(&bytes).to_hex(),
            key,
        }))
    }

    /// The execution that the directory holds for this object.
    pub(super) fn load(&self) -> Result<Option<Pair>, Failure> {
        let path = self.directory.join(&self.name);
        if !path
            .try_exists()
            .map_err(|error| Failure::at(&path, error))?
        {
            return Ok(None);
        }
        let file: ResultFile =
            canonical::from_slice(&read(&path)?).map_err(|error| Failure::at(&path, error))?;
        if file.key != self.key {
            return Err(Failure::at(&path, "the result holds another object"));
        }
        Ok(Some(Pair {
            id: file.key.id,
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
            key: &self.key,
            reference,
            candidate: product,
        };
        let path = self.directory.join(&self.name);
        let temporary = self.directory.join(format!(
            ".{}.tmp-{}-{}",
            self.name,
            platform::process::current_process_id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        let bytes = canonical::to_vec(&file).map_err(|error| Failure::at(&path, error))?;
        let mut output = std::fs::File::create_new(&temporary)
            .map_err(|error| Failure::at(&temporary, error))?;
        let written = output.write_all(&bytes).and_then(|()| output.sync_all());
        drop(output);
        if let Err(error) = written.and_then(|()| std::fs::rename(&temporary, &path)) {
            let _ = std::fs::remove_file(&temporary);
            return Err(Failure::at(&path, error));
        }
        platform::fs::sync_directory(self.directory).map_err(|error| Failure::at(&path, error))
    }
}
