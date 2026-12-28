//! The unfinished part of a reference run over the generated corpus. Each
//! `ok` outcome is kept below `target/gate/reference/generated` until its run
//! ends, so a run that is stopped resumes instead of starting over.

use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::digest::Digest;
use serde::{Deserialize, Serialize};

use crate::failure::Failure;
use crate::manifest::Case;
use crate::run::{Outcome, OutcomeKind};

#[cfg(test)]
mod tests;

const DIRECTORY: &str = "target/gate/reference/generated";

/// An outcome with what it was observed on: the program bytes and the pin.
#[derive(Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
struct Kept {
    compiler: Digest,
    outcome: Outcome,
    source: Digest,
}

pub(super) struct Spool {
    directory: PathBuf,
    compiler: Digest,
}

impl Spool {
    /// The spool of a run below `root` whose outcomes come from `compiler`.
    pub(super) fn new(root: &Path, compiler: Digest) -> Spool {
        Spool {
            directory: root.join(DIRECTORY),
            compiler,
        }
    }

    fn path(&self, case: &Case) -> PathBuf {
        self.directory
            .join(format!("{}.json", case.id.replace('/', "-")))
    }

    /// The kept outcome of `case` that `compiler` observed on the bytes of
    /// its digest. A missing, damaged or foreign entry counts as absent.
    pub(super) fn kept(&self, case: &Case) -> Option<Outcome> {
        let Ok(bytes) = std::fs::read(self.path(case)) else {
            return None;
        };
        let Ok(kept) = canonical::from_slice::<Kept>(&bytes) else {
            return None;
        };
        let same = kept.source == case.digest && kept.compiler == self.compiler;
        same.then_some(kept.outcome)
    }

    /// Keeps the `ok` outcome of `case` by a temporary file and one rename.
    /// Another outcome has nothing that a later run may resume.
    pub(super) fn keep(&self, case: &Case, outcome: &Outcome) -> Result<(), Failure> {
        if outcome.kind != OutcomeKind::Ok {
            return Ok(());
        }
        let path = self.path(case);
        let kept = Kept {
            compiler: self.compiler,
            outcome: outcome.clone(),
            source: case.digest,
        };
        let bytes = canonical::to_vec(&kept).map_err(|error| Failure::at(&path, error))?;
        let temporary =
            path.with_extension(format!("tmp-{}", platform::process::current_process_id()));
        std::fs::create_dir_all(&self.directory)
            .and_then(|()| std::fs::write(&temporary, bytes))
            .and_then(|()| std::fs::rename(&temporary, &path))
            .map_err(|error| Failure::at(&path, error))
    }

    /// Removes the kept outcomes once their run ended.
    pub(super) fn clear(&self) -> Result<(), Failure> {
        match std::fs::remove_dir_all(&self.directory) {
            Err(error) if error.kind() != std::io::ErrorKind::NotFound => {
                Err(Failure::at(&self.directory, error))
            }
            _ => Ok(()),
        }
    }
}
