//! Compiler `FileLoader` wrapper recording exact source digests consumed during parsing and expansion.

use std::collections::{BTreeMap, BTreeSet};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use instance::callback::SourceDigest;
use receipt::digest::Digest;
use rustc_hir::def_id::LOCAL_CRATE;
use rustc_session::Session;
use rustc_span::source_map::{FileLoader, RealFileLoader};
use rustc_span::{FileName, SourceFile};

/// Shared map of non-secret file paths to the exact SHA-256 digest of bytes first read by `rustc`.
pub type SharedObservedSources = Arc<Mutex<BTreeMap<PathBuf, Digest>>>;

/// Allocates an empty [`SharedObservedSources`] map for one adapter session.
#[must_use]
pub fn new_observed_sources() -> SharedObservedSources {
    Arc::new(Mutex::new(BTreeMap::new()))
}

/// [`FileLoader`] delegating I/O to [`RealFileLoader`] while recording the exact bytes read by `rustc`.
pub struct RecordingFileLoader {
    inner: RealFileLoader,
    observed: SharedObservedSources,
}

impl RecordingFileLoader {
    /// Creates a [`RecordingFileLoader`] writing first-read file digests into `observed`.
    #[must_use]
    pub fn new(observed: SharedObservedSources) -> RecordingFileLoader {
        RecordingFileLoader {
            inner: RealFileLoader,
            observed,
        }
    }

    fn record_bytes(&self, path: &Path, bytes: &[u8]) {
        self.record_bytes_with(path, bytes, Digest::of);
    }

    fn record_bytes_with(&self, path: &Path, bytes: &[u8], hash_fn: impl FnOnce(&[u8]) -> Digest) {
        let cwd = platform::process::working_directory().unwrap_or_default();
        let resolved = resolve_against(&cwd, path);
        if is_secret_or_symlinked_secret(&resolved) {
            return;
        }
        let mut guard = self
            .observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entry(resolved).or_insert_with(|| hash_fn(bytes));
    }
}

impl FileLoader for RecordingFileLoader {
    fn file_exists(&self, path: &Path) -> bool {
        self.inner.file_exists(path)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        let contents = self.inner.read_file(path)?;
        self.record_bytes(path, contents.as_bytes());
        Ok(contents)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let bytes = self.inner.read_binary_file(path)?;
        self.record_bytes(path, &bytes);
        Ok(bytes)
    }

    fn current_directory(&self) -> io::Result<PathBuf> {
        self.inner.current_directory()
    }
}

pub(super) fn collect_observed_sources(
    sess: &Session,
    observed: &SharedObservedSources,
) -> Vec<SourceDigest> {
    let cwd = platform::process::working_directory().unwrap_or_default();
    let mut seen = BTreeSet::new();
    let mut out = Vec::new();
    let snapshot: Vec<(PathBuf, Digest)> = observed
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .iter()
        .map(|(path, digest)| (path.clone(), *digest))
        .collect();
    for (path, digest) in snapshot {
        push_encoded_source(&path, digest, &mut seen, &mut out);
    }
    for sf in sess.source_map().files().iter() {
        if let Some((path, digest)) = fallback_source_map_digest(sf, &cwd) {
            push_encoded_source(&path, digest, &mut seen, &mut out);
        }
    }
    out
}

fn push_encoded_source(
    path: &Path,
    digest: Digest,
    seen: &mut BTreeSet<Vec<u8>>,
    out: &mut Vec<SourceDigest>,
) {
    let encoded = platform::fs::encode_path(path);
    if seen.insert(encoded.clone()) {
        out.push(SourceDigest {
            path: encoded,
            digest: digest.to_hex(),
        });
    }
}

fn fallback_source_map_digest(sf: &SourceFile, cwd: &Path) -> Option<(PathBuf, Digest)> {
    if sf.cnum != LOCAL_CRATE {
        return None;
    }
    let FileName::Real(real) = &sf.name else {
        return None;
    };
    let resolved = resolve_against(cwd, real.local_path()?);
    if is_secret_or_symlinked_secret(&resolved) {
        return None;
    }
    let digest = match sf.src.as_deref() {
        Some(text) => Digest::of(text.as_bytes()),
        None => Digest::of(&fs::read(&resolved).ok()?),
    };
    Some((resolved, digest))
}

fn resolve_against(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_relative() {
        cwd.join(path)
    } else {
        path.to_path_buf()
    }
}

fn is_secret_or_symlinked_secret(path: &Path) -> bool {
    if is_secret_path(path) {
        return true;
    }
    path.canonicalize()
        .is_ok_and(|target| is_secret_path(&target))
}

fn is_secret_path(path: &Path) -> bool {
    let Some(name) = path.file_name().map(|n| n.to_string_lossy()) else {
        return false;
    };
    let ext = path.extension();
    name.starts_with(".env") || ext.is_some_and(|e| e == "pem" || e == "key")
}

#[cfg(test)]
mod tests {
    use std::cell::Cell;
    use std::fs;
    use std::path::Path;

    use receipt::digest::Digest;
    use rustc_span::source_map::FileLoader as _;

    use super::{RecordingFileLoader, is_secret_or_symlinked_secret, new_observed_sources};

    fn count_hash(calls: &Cell<usize>, bytes: &[u8]) -> Digest {
        calls.set(calls.get() + 1);
        Digest::of(bytes)
    }

    fn assert_secret_paths_skip_hashing(dir: &Path, loader: &RecordingFileLoader) {
        let env_secret = dir.join(".env.local");
        let key_secret = dir.join("signing.key");
        let pem_secret = dir.join("cert.pem");
        fs::write(&env_secret, b"SECRET=1\n").unwrap();
        fs::write(&key_secret, b"PRIVATE_KEY\n").unwrap();
        fs::write(&pem_secret, b"CERT\n").unwrap();
        let hash_calls = Cell::new(0_usize);
        for secret in [&env_secret, &key_secret, &pem_secret] {
            assert!(is_secret_or_symlinked_secret(secret));
            loader.record_bytes_with(secret, b"SECRET", |b| count_hash(&hash_calls, b));
        }
        #[cfg(unix)]
        assert_symlinked_secret_skips_hashing(dir, &env_secret, loader, &hash_calls);
        assert_eq!(
            hash_calls.get(),
            0,
            "excluded secret files must not be hashed"
        );
    }

    #[cfg(unix)]
    fn assert_symlinked_secret_skips_hashing(
        dir: &Path,
        env_secret: &Path,
        loader: &RecordingFileLoader,
        hash_calls: &Cell<usize>,
    ) {
        let alias = dir.join("included_secret.rs");
        platform::fs::symlink(env_secret, &alias).unwrap();
        loader.record_bytes_with(&alias, b"SECRET", |b| count_hash(hash_calls, b));
    }

    fn check_recording_loader_retains_first_read_digest_and_filters_secrets() {
        let dir = platform::fs::temporary_root().unwrap().join(format!(
            "recording-loader-test-{}",
            platform::process::current_process_id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir).unwrap();
        let src = dir.join("lib.rs");
        fs::write(&src, b"pub fn v() -> u32 { 1 }\n").unwrap();
        let expected = Digest::of(b"pub fn v() -> u32 { 1 }\n");

        let observed = new_observed_sources();
        let loader = RecordingFileLoader::new(observed.clone());
        let first = loader.read_file(&src).unwrap();
        assert_eq!(first, "pub fn v() -> u32 { 1 }\n");

        fs::write(&src, b"pub fn v() -> u32 { 999 }\n").unwrap();
        let _ = loader.read_file(&src).unwrap();
        let recorded = observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&src)
            .copied();
        assert_eq!(recorded, Some(expected));

        assert_secret_paths_skip_hashing(&dir, &loader);
        let env_secret = dir.join(".env");
        fs::write(&env_secret, b"SECRET=1\n").unwrap();
        let _ = loader.read_file(&env_secret).unwrap();
        let count = observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .len();
        assert_eq!(count, 1);
        let _ = fs::remove_dir_all(&dir);
    }

    #[test]
    fn recording_loader_retains_first_read_digest_and_filters_secrets() {
        check_recording_loader_retains_first_read_digest_and_filters_secrets();
    }
}
