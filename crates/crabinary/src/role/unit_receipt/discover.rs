//! Output file hashing, `(st_dev, st_ino)` identity recording, and compiler-observed source snapshotting for S1 unit receipts (D51).

use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::path::{Component, Path, PathBuf};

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
        let file = File::open(path).map_err(|_| receipts_dir.to_path_buf())?;
        let digest = Digest::from_reader(&file).map_err(|_| receipts_dir.to_path_buf())?;
        let meta = file.metadata().map_err(|_| receipts_dir.to_path_buf())?;
        items.push(IndexedOutput {
            relative_path: relative_output_path(path, target_dir),
            digest,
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

pub(super) fn snapshot_source_inputs(
    paths: &[PathBuf],
    observed: &[(PathBuf, Digest)],
) -> Vec<Snapshot<Saved>> {
    let index = build_observed_index(observed);
    let mut covered_keys = BTreeSet::new();
    let mut by_path = BTreeMap::new();
    for path in paths {
        if let Some(digest) = lookup_or_read_source(path, &index, &mut covered_keys) {
            by_path.insert(path.to_string_lossy().into_owned(), digest);
        }
    }
    for (obs_path, digest) in observed {
        let norm = normalize_lexical(obs_path);
        if !covered_keys.contains(&norm) {
            covered_keys.insert(norm);
            by_path
                .entry(obs_path.to_string_lossy().into_owned())
                .or_insert(*digest);
        }
    }
    by_path
        .into_iter()
        .map(|(path, digest)| Snapshot::new(path, digest))
        .collect()
}

fn build_observed_index(observed: &[(PathBuf, Digest)]) -> BTreeMap<PathBuf, Digest> {
    let mut map = BTreeMap::new();
    for (path, digest) in observed {
        map.entry(path.clone()).or_insert(*digest);
        map.entry(normalize_lexical(path)).or_insert(*digest);
        if let Ok(canon) = path.canonicalize() {
            map.entry(canon).or_insert(*digest);
        }
    }
    map
}

fn lookup_or_read_source(
    path: &Path,
    index: &BTreeMap<PathBuf, Digest>,
    covered_keys: &mut BTreeSet<PathBuf>,
) -> Option<Digest> {
    let norm = normalize_lexical(path);
    if let Some(digest) = index.get(path).or_else(|| index.get(&norm)).copied() {
        covered_keys.insert(norm);
        return Some(digest);
    }
    if let Ok(canon) = path.canonicalize()
        && let Some(digest) = index.get(&canon).copied()
    {
        covered_keys.insert(norm);
        covered_keys.insert(canon);
        return Some(digest);
    }
    let digest = Digest::from_reader(File::open(path).ok()?).ok()?;
    covered_keys.insert(norm);
    Some(digest)
}

fn normalize_lexical(path: &Path) -> PathBuf {
    let mut clean = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = clean.pop();
            }
            other => clean.push(other.as_os_str()),
        }
    }
    clean
}

#[cfg(test)]
mod tests {
    use std::fs;
    use std::io;
    use std::path::Path;

    use super::{Digest, file_identity, hash_and_stat_outputs, snapshot_source_inputs};

    #[test]
    fn receipts_use_observed_sources_before_reading_disk() -> io::Result<()> {
        check_receipt_digests()
    }

    fn check_receipt_digests() -> io::Result<()> {
        let root = Path::new(env!("CARGO_MANIFEST_DIR"));
        let path = root.join("Cargo.toml");
        let paths = std::slice::from_ref(&path);
        let disk = Digest::of(&fs::read(&path)?);
        let outputs = hash_and_stat_outputs(paths, Some(root), root).unwrap();
        assert_eq!(outputs[0].relative_path, "Cargo.toml");
        assert_eq!(outputs[0].digest, disk);
        let identity = file_identity(&fs::metadata(&path)?).ok();
        assert_eq!(outputs[0].identity, identity);
        let fallback = snapshot_source_inputs(paths, &[]);
        assert_eq!(fallback[0].digest(), disk);
        let observed = Digest::of(b"compiler input");
        let snapshot = snapshot_source_inputs(paths, &[(path.clone(), observed)]);
        assert_eq!(snapshot.len(), 1);
        assert_eq!(snapshot[0].digest(), observed);
        Ok(())
    }
}
