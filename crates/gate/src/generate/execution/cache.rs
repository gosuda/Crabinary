//! The shared candidate executions of a gate run (Promotion and revocation
//! rule 13).

use std::path::Path;

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use serde::{Deserialize, Serialize};

use super::Candidate;
use crate::failure::{Failure, read};
use crate::manifest::Case;
use crate::run::{Outcome, Pair};

/// The object of one execution. The tested capability is not part of it, so
/// each capability of the permitted set can use the execution.
#[derive(PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Key {
    id: String,
    digest: Digest,
    lock: Option<Digest>,
    owner: String,
    permitted: Vec<Capability>,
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

impl<'a> Shared<'a> {
    /// The result of `case` below `directory`. A withheld-capability control
    /// is its own execution, so it gets none.
    pub(super) fn of(
        case: &Case,
        candidate: &Candidate<'_>,
        directory: Option<&'a Path>,
    ) -> Result<Option<Shared<'a>>, Failure> {
        let Some(directory) = directory.filter(|_| candidate.permitted.contains(candidate.tested))
        else {
            return Ok(None);
        };
        let key = Key {
            id: case.id.clone(),
            digest: case.digest,
            lock: case.lock_digest,
            owner: format!("{:?}", candidate.tested.owner()),
            permitted: candidate.permitted.to_vec(),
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

    /// Stores the execution by a temporary name and one rename.
    pub(super) fn store(self, reference: &Outcome, product: &Outcome) -> Result<(), Failure> {
        let file = ResultFile {
            key: self.key,
            reference: reference.clone(),
            candidate: product.clone(),
        };
        let path = self.directory.join(&self.name);
        let temporary = self
            .directory
            .join(format!(".{}.tmp-{}", self.name, std::process::id()));
        let bytes = canonical::to_vec(&file).map_err(|error| Failure::at(&path, error))?;
        std::fs::write(&temporary, bytes)
            .and_then(|()| std::fs::rename(&temporary, &path))
            .map_err(|error| Failure::at(&path, error))
    }
}
