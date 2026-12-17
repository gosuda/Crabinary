//! Content-addressed generation store and dependency validation (`SPEC.md` 4, 6).

use std::path::{Path, PathBuf};

use crate::adapter::{ReuseDecision, SavedDisk, UnitId};
use crate::error::CrabinaryError;

/// Handle to the local shared artifact store rooted at a mode-`0700` directory.
#[derive(Clone, Debug)]
pub struct GenerationStore {
    root: PathBuf,
}

impl GenerationStore {
    /// Opens or initializes a generation store at `root`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Unimplemented`] until Wave 1 implements the cache store.
    pub fn open(_root: PathBuf) -> Result<Self, CrabinaryError> {
        Err(CrabinaryError::Unimplemented(
            "cache::GenerationStore::open",
        ))
    }

    /// Returns the filesystem root of the store.
    #[must_use]
    pub fn root(&self) -> &Path {
        &self.root
    }

    /// Looks up a published generation for `unit` against a [`SavedDisk`] snapshot.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Unimplemented`] until Wave 1 implements `K1`/`K2` lookup.
    pub fn lookup(
        &self,
        _unit: UnitId,
        _snapshot: SavedDisk,
    ) -> Result<ReuseDecision, CrabinaryError> {
        Err(CrabinaryError::Unimplemented(
            "cache::GenerationStore::lookup",
        ))
    }
}

/// Resolves the default store directory from `CRABINARY_STORE_DIR`, `XDG_CACHE_HOME`, or `HOME`.
///
/// # Errors
///
/// Returns [`CrabinaryError::Unimplemented`] until Wave 1 implements store initialization.
pub fn default_store_dir() -> Result<PathBuf, CrabinaryError> {
    Err(CrabinaryError::Unimplemented("cache::default_store_dir"))
}
