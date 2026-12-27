//! Output file hashing, `(st_dev, st_ino)` identity recording, and source input snapshotting for S1 unit receipts (D51).

use std::fs;
use std::path::{Path, PathBuf};

use platform::artifact::{FileIdentity, file_identity};
use receipt::digest::Digest;
use receipt::snapshot::{Saved, Snapshot};

pub(super) struct IndexedOutput {
    pub relative_path: String,
    pub digest: Digest,
    pub identity: Option<FileIdentity>,
}

pub(super) fn hash_and_stat_outputs(
    paths: &[PathBuf],
    target_dir: Option<&Path>,
    receipts_dir: &Path,
) -> Result<Vec<IndexedOutput>, PathBuf> {
    let mut items = Vec::with_capacity(paths.len());
    for path in paths {
        let bytes = fs::read(path).map_err(|_| receipts_dir.to_path_buf())?;
        let meta = fs::metadata(path).map_err(|_| receipts_dir.to_path_buf())?;
        items.push(IndexedOutput {
            relative_path: relative_output_path(path, target_dir),
            digest: Digest::of(&bytes),
            identity: file_identity(&meta).ok(),
        });
    }
    items.sort_by(|left, right| left.relative_path.cmp(&right.relative_path));
    Ok(items)
}

fn relative_output_path(path: &Path, target_dir: Option<&Path>) -> String {
    if let Some(root) = target_dir {
        if let Ok(rel) = path.strip_prefix(root) {
            return rel.to_string_lossy().into_owned();
        }
        if let (Ok(canon_path), Ok(canon_root)) = (path.canonicalize(), root.canonicalize())
            && let Ok(rel) = canon_path.strip_prefix(&canon_root)
        {
            return rel.to_string_lossy().into_owned();
        }
    }
    path.to_string_lossy().into_owned()
}

pub(super) fn snapshot_source_inputs(paths: &[PathBuf]) -> Vec<Snapshot<Saved>> {
    paths
        .iter()
        .filter_map(|path| {
            let bytes = fs::read(path).ok()?;
            Some(Snapshot::new(
                path.to_string_lossy().into_owned(),
                Digest::of(&bytes),
            ))
        })
        .collect()
}
