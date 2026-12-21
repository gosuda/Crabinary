//! Borrowed UTF-16 mapping and session-local open documents.

mod line_index;

use std::collections::BTreeMap;
use std::ops::Range;
use std::sync::Arc;

pub use line_index::{LineIndex, build_line_index};

use crate::adapter::{SavedDisk, SnapshotHash, UnsavedOverlay};
use crate::error::CrabinaryError;

#[derive(Clone, Copy, Default)]
pub(crate) struct DocGeneration(u64);

#[derive(Clone)]
pub(crate) struct Change<'a> {
    pub range: Option<Range<(u32, u32)>>,
    pub text: &'a str,
}

#[derive(Clone)]
pub(crate) struct Document {
    pub overlay: Arc<UnsavedOverlay>,
    pub index: Arc<LineIndex>,
    pub synced: bool,
    last_seen: i32,
}

pub(crate) type Snapshot = Arc<BTreeMap<String, Document>>;

#[derive(Default)]
pub(crate) struct Documents {
    pub open: Snapshot,
    generation: DocGeneration,
}

fn invalid_change() -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "document synchronization",
        detail: "invalid version, range or document size".into(),
    }
}

const MAX_TEXT: usize = 16 * 1024 * 1024;
pub(crate) const MAX_CHANGES: usize = 65_536;

fn saved_hash(path: &str) -> Result<SnapshotHash, CrabinaryError> {
    let metadata = match std::fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(SnapshotHash::ZERO),
        Err(err) => return Err(CrabinaryError::io_path("inspect open document", path, err)),
    };
    if !metadata.is_file() || metadata.len() > MAX_TEXT as u64 {
        return Ok(SnapshotHash::ZERO);
    }
    let file = std::fs::File::open(path)
        .map_err(|e| CrabinaryError::io_path("open saved document", path, e))?;
    let mut hash = blake3::Hasher::new();
    hash.update_reader(file)
        .map_err(|e| CrabinaryError::io_path("hash saved document", path, e))?;
    Ok(SnapshotHash::from_bytes(*hash.finalize().as_bytes()))
}

impl Documents {
    pub fn open(&mut self, path: String, version: i32, text: String) -> Result<(), CrabinaryError> {
        if text.len() > MAX_TEXT {
            return Err(invalid_change());
        }
        let index = build_line_index(&text)?;
        self.generation.0 = self
            .generation
            .0
            .checked_add(1)
            .ok_or_else(invalid_change)?;
        let disk = saved_hash(&path)?;
        let overlay = UnsavedOverlay::new(
            SavedDisk(disk),
            1,
            self.generation.0,
            path.clone().into(),
            version,
            text,
        );
        Arc::make_mut(&mut self.open).insert(
            path,
            Document {
                overlay: Arc::new(overlay),
                index: Arc::new(index),
                synced: true,
                last_seen: version,
            },
        );
        Ok(())
    }

    #[cfg(test)]
    pub fn change(
        &mut self,
        path: &str,
        version: i32,
        changes: &[Change<'_>],
    ) -> Result<(), CrabinaryError> {
        self.change_with_checkpoint(path, version, changes, || Ok(()))
    }

    pub fn change_with_checkpoint(
        &mut self,
        path: &str,
        version: i32,
        changes: &[Change<'_>],
        mut checkpoint: impl FnMut() -> Result<(), CrabinaryError>,
    ) -> Result<(), CrabinaryError> {
        let document = Arc::make_mut(&mut self.open)
            .get_mut(path)
            .ok_or_else(invalid_change)?;
        let result = document.apply(version, changes, &mut checkpoint);
        document.last_seen = document.last_seen.max(version);
        document.synced = result.is_ok();
        result
    }

    pub fn close(&mut self, path: &str) {
        Arc::make_mut(&mut self.open).remove(path);
    }
}

impl Document {
    fn apply(
        &mut self,
        version: i32,
        changes: &[Change<'_>],
        checkpoint: &mut impl FnMut() -> Result<(), CrabinaryError>,
    ) -> Result<(), CrabinaryError> {
        let old = &self.overlay;
        if version <= self.last_seen
            || changes.is_empty()
            || changes.len() > MAX_CHANGES
            || (!self.synced && changes[0].range.is_some())
        {
            return Err(invalid_change());
        }
        let (text, index) = line_index::apply_changes(old.text(), changes, checkpoint)?;
        checkpoint()?;
        self.overlay = Arc::new(UnsavedOverlay::new(
            old.base(),
            old.session_id(),
            old.document_generation(),
            old.path().to_owned(),
            version,
            text,
        ));
        self.index = Arc::new(index);
        Ok(())
    }
}

#[cfg(test)]
mod tests;
