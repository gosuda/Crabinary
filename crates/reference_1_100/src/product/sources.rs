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

    fn record_digest_with(&self, path: &Path, compute: impl FnOnce() -> Digest) {
        let cwd = platform::process::working_directory().unwrap_or_default();
        let resolved = resolve_against(&cwd, path);
        if is_secret_or_symlinked_secret(&resolved) {
            return;
        }
        let mut guard = self
            .observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        guard.entry(resolved).or_insert_with(compute);
    }
}

impl FileLoader for RecordingFileLoader {
    fn file_exists(&self, path: &Path) -> bool {
        self.inner.file_exists(path)
    }

    fn read_file(&self, path: &Path) -> io::Result<String> {
        let contents = self.inner.read_file(path)?;
        self.record_digest_with(path, || Digest::of(contents.as_bytes()));
        Ok(contents)
    }

    fn read_binary_file(&self, path: &Path) -> io::Result<Arc<[u8]>> {
        let bytes = self.inner.read_binary_file(path)?;
        self.record_digest_with(path, || Digest::of(&bytes));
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
    use std::fs;
    use std::io;
    use std::path::Path;
    use std::sync::atomic::{AtomicUsize, Ordering};

    use receipt::digest::Digest;
    use rustc_span::source_map::FileLoader as _;

    use super::{RecordingFileLoader, is_secret_or_symlinked_secret, new_observed_sources};

    fn counted_digest(calls: &AtomicUsize) -> Digest {
        calls.fetch_add(1, Ordering::SeqCst);
        Digest::of(b"SECRET=1\n")
    }

    fn assert_excluded_secret_skips_hash_closure(
        loader: &RecordingFileLoader,
        dir: &Path,
    ) -> io::Result<()> {
        let calls = AtomicUsize::new(0);
        for name in [".env", ".env.local", "cert.pem", "signing.key"] {
            let secret = dir.join(name);
            fs::write(&secret, b"SECRET=1\n")?;
            assert!(is_secret_or_symlinked_secret(&secret));
            loader.record_digest_with(&secret, || counted_digest(&calls));
        }
        #[cfg(unix)]
        {
            let link = dir.join("public_alias.txt");
            platform::fs::symlink(&dir.join(".env"), &link)?;
            loader.record_digest_with(&link, || counted_digest(&calls));
        }
        assert_eq!(calls.load(Ordering::SeqCst), 0);
        Ok(())
    }

    fn check_recording_loader_retains_first_read_digest_and_filters_secrets() -> io::Result<()> {
        let dir = platform::fs::temporary_root()?.join(format!(
            "recording-loader-test-{}",
            platform::process::current_process_id()
        ));
        let _ = fs::remove_dir_all(&dir);
        fs::create_dir_all(&dir)?;
        let src = dir.join("lib.rs");
        fs::write(&src, b"pub fn v() -> u32 { 1 }\n")?;
        let expected = Digest::of(b"pub fn v() -> u32 { 1 }\n");

        let observed = new_observed_sources();
        let loader = RecordingFileLoader::new(observed.clone());
        let first = loader.read_file(&src)?;
        assert_eq!(first, "pub fn v() -> u32 { 1 }\n");

        let repeat_calls = AtomicUsize::new(0);
        loader.record_digest_with(&src, || counted_digest(&repeat_calls));
        assert_eq!(repeat_calls.load(Ordering::SeqCst), 0);

        fs::write(&src, b"pub fn v() -> u32 { 999 }\n")?;
        let _ = loader.read_file(&src)?;
        let recorded = observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .get(&src)
            .copied();
        assert_eq!(recorded, Some(expected));

        verify_secret_reads_unrecorded(&loader, &observed, &dir)?;
        let _ = fs::remove_dir_all(&dir);
        Ok(())
    }

    fn verify_secret_reads_unrecorded(
        loader: &RecordingFileLoader,
        observed: &super::SharedObservedSources,
        dir: &Path,
    ) -> io::Result<()> {
        assert_excluded_secret_skips_hash_closure(loader, dir)?;
        let env_secret = dir.join(".env");
        let _ = loader.read_file(&env_secret)?;
        let _ = loader.read_binary_file(&env_secret)?;
        let has_secret = observed
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner)
            .contains_key(&env_secret);
        assert!(!has_secret);
        Ok(())
    }

    #[test]
    fn recording_loader_retains_first_read_digest_and_filters_secrets() -> io::Result<()> {
        check_recording_loader_retains_first_read_digest_and_filters_secrets()
    }
}
