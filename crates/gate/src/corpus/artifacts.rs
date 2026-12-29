//! Path, hard-link identity and unambiguous content-digest matching for
//! recorded Cargo outputs, including uplifted artifacts that Cargo copies
//! rather than hard-links (D51).

use std::collections::BTreeMap;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::sync::OnceLock;

use receipt::digest::Digest;

use super::output::Build;
use super::record::{Invocation, path_option};
use crate::failure::Failure;

/// The device and inode of the file at `path`.
pub(super) fn identity(path: &Path) -> Option<(u64, u64)> {
    std::fs::metadata(path)
        .ok()
        .and_then(|stat| stat_identity(&stat))
}

fn stat_identity(stat: &std::fs::Metadata) -> Option<(u64, u64)> {
    platform::artifact::file_identity(stat)
        .ok()
        .map(|found| (found.device(), found.node()))
}

fn file_digest(path: &Path) -> Option<Digest> {
    std::fs::File::open(path).and_then(Digest::from_reader).ok()
}

/// Target metadata recorded on a producing compile invocation.
#[derive(Clone, Debug, Default)]
pub(super) struct UnitMeta {
    manifest_dir: Option<PathBuf>,
    bin_name: Option<String>,
    crate_name: Option<String>,
    test: bool,
}

/// Extracts target metadata from one recorded compile `invocation`.
pub(super) fn unit_meta(invocation: &Invocation) -> UnitMeta {
    UnitMeta {
        manifest_dir: invocation
            .env_value("CARGO_MANIFEST_DIR")
            .map(PathBuf::from),
        bin_name: invocation
            .env_value("CARGO_BIN_NAME")
            .and_then(OsStr::to_str)
            .map(str::to_owned),
        crate_name: invocation
            .value("--crate-name")
            .and_then(OsStr::to_str)
            .map(str::to_owned),
        test: invocation.args.iter().any(|arg| arg == "--test"),
    }
}

/// Optional target constraints known at an artifact lookup site.
#[derive(Clone, Copy, Debug, Default)]
pub(super) struct ArtifactHint<'a> {
    pub(super) target: Option<&'a str>,
    pub(super) manifest_dir: Option<&'a Path>,
    pub(super) test: Option<bool>,
}

fn same_directory(left: &Path, right: &Path) -> bool {
    left == right || identity(left).is_some_and(|found| Some(found) == identity(right))
}

fn target_matches(meta: &UnitMeta, target: &str) -> bool {
    if let Some(bin) = meta.bin_name.as_deref() {
        return bin == target;
    }
    meta.crate_name
        .as_deref()
        .is_some_and(|name| name == target || name == target.replace('-', "_"))
}

fn meta_matches(meta: &UnitMeta, hint: ArtifactHint<'_>) -> bool {
    let test_ok = hint.test.is_none_or(|expected| meta.test == expected);
    let dir_ok = match (hint.manifest_dir, meta.manifest_dir.as_deref()) {
        (Some(expected), Some(actual)) => same_directory(expected, actual),
        _ => true,
    };
    let target_ok = hint
        .target
        .is_none_or(|expected| target_matches(meta, expected));
    test_ok && dir_ok && target_ok
}

struct CopyCandidate<V> {
    reference: PathBuf,
    digest: OnceLock<Digest>,
    meta: UnitMeta,
    value: V,
}

impl<V> CopyCandidate<V> {
    fn digest(&self) -> Option<Digest> {
        if let Some(cached) = self.digest.get() {
            return Some(*cached);
        }
        let computed = file_digest(&self.reference)?;
        let _ = self.digest.set(computed);
        Some(computed)
    }
}

/// Maps reference `--out-dir` files to `V` by path, hard-link identity, or
/// unambiguous SHA-256 content + unit-metadata copy match.
pub(super) struct ArtifactMap<V> {
    paths: BTreeMap<PathBuf, V>,
    identities: BTreeMap<(u64, u64), V>,
    copies: BTreeMap<u64, Vec<CopyCandidate<V>>>,
}

impl<V> Default for ArtifactMap<V> {
    fn default() -> Self {
        Self {
            paths: BTreeMap::new(),
            identities: BTreeMap::new(),
            copies: BTreeMap::new(),
        }
    }
}

/// Records `reference` -> `value` under `meta`.
pub(super) fn insert_artifact<V: Clone>(
    map: &mut ArtifactMap<V>,
    reference: PathBuf,
    meta: &UnitMeta,
    value: V,
) {
    map.paths.insert(reference.clone(), value.clone());
    let Ok(stat) = std::fs::metadata(&reference) else {
        return;
    };
    if let Some(found) = stat_identity(&stat) {
        map.identities.insert(found, value.clone());
    }
    if stat.is_file() {
        map.copies
            .entry(stat.len())
            .or_default()
            .push(CopyCandidate {
                reference,
                digest: OnceLock::new(),
                meta: meta.clone(),
                value,
            });
    }
}

fn unique_value<'a, V: PartialEq>(mut values: impl Iterator<Item = &'a V>) -> Option<&'a V> {
    let first = values.next()?;
    values.all(|other| other == first).then_some(first)
}

fn resolve_copy<'a, V: PartialEq>(
    bucket: &'a [CopyCandidate<V>],
    path: &Path,
    hint: ArtifactHint<'_>,
) -> Option<&'a V> {
    let compatible: Vec<_> = bucket
        .iter()
        .filter(|entry| meta_matches(&entry.meta, hint))
        .collect();
    if compatible.is_empty() {
        return None;
    }
    let wanted = file_digest(path)?;
    let matching = compatible
        .into_iter()
        .filter(|entry| entry.digest() == Some(wanted))
        .map(|entry| &entry.value);
    unique_value(matching)
}

fn lookup_exact<'a, V>(map: &'a ArtifactMap<V>, path: &Path) -> Option<&'a V> {
    if let Some(found) = map.paths.get(path) {
        return Some(found);
    }
    map.identities.get(&identity(path)?)
}

/// Looks up `path` by exact path, hard-link identity, or unambiguous copied
/// content and target metadata.
pub(super) fn lookup_artifact<'a, V: PartialEq>(
    map: &'a ArtifactMap<V>,
    path: &Path,
    hint: ArtifactHint<'_>,
) -> Option<&'a V> {
    if let Some(found) = map.paths.get(path) {
        return Some(found);
    }
    let stat = std::fs::metadata(path).ok()?;
    if let Some(found) = stat_identity(&stat).and_then(|key| map.identities.get(&key)) {
        return Some(found);
    }
    if !stat.is_file() {
        return None;
    }
    let bucket = map.copies.get(&stat.len())?;
    resolve_copy(bucket, path, hint)
}

/// Looks up an environment variable `(name, value)`: `CARGO_BIN_EXE_<target>`
/// accepts copied binaries matching `<target>`, while arbitrary environment
/// variables match only exact paths or hard-link identities.
pub(super) fn lookup_env<'a, V: PartialEq>(
    map: &'a ArtifactMap<V>,
    name: &OsStr,
    value: &OsStr,
    manifest_dir: Option<&Path>,
) -> Option<&'a V> {
    let path = Path::new(value);
    let Some(target) = name
        .to_str()
        .and_then(|key| key.strip_prefix("CARGO_BIN_EXE_"))
    else {
        return lookup_exact(map, path);
    };
    let hint = ArtifactHint {
        target: Some(target),
        manifest_dir,
        test: Some(false),
    };
    lookup_artifact(map, path, hint)
}

/// The outputs of the replayed units.
#[derive(Default)]
pub(super) struct Files {
    pub(super) artifacts: ArtifactMap<PathBuf>,
    /// The private output directory of each replayed unit.
    pub(super) directories: Vec<PathBuf>,
}

impl Files {
    /// Records that `invocation` of `reference` wrote its outputs into `own`.
    pub(super) fn record(
        &mut self,
        invocation: &Invocation,
        reference: &Path,
        own: PathBuf,
    ) -> Result<(), Failure> {
        let meta = unit_meta(invocation);
        let entries = std::fs::read_dir(&own)
            .and_then(Iterator::collect::<Result<Vec<_>, _>>)
            .map_err(|error| Failure::at(&own, error))?;
        for entry in entries {
            let old = reference.join(entry.file_name());
            insert_artifact(&mut self.artifacts, old, &meta, entry.path());
        }
        self.directories.push(own);
        Ok(())
    }

    /// `name=path` of `--extern` with the replayed path.
    pub(super) fn external(&self, value: &OsStr) -> OsString {
        let Some((prefix, path)) = path_option(value) else {
            return value.to_owned();
        };
        let Some(replayed) = lookup_artifact(&self.artifacts, &path, ArtifactHint::default())
        else {
            return value.to_owned();
        };
        let mut joined = OsString::from(prefix);
        joined.push(replayed);
        joined
    }
}

/// Points each executable and dynamic library of `build` at its replayed
/// output, so that no candidate test runs a reference binary.
pub(super) fn redirect(files: &Files, build: &mut Build) -> Result<(), Failure> {
    for executable in &mut build.executables {
        let hint = ArtifactHint {
            target: Some(&executable.target.name),
            manifest_dir: executable.manifest_dir.as_deref(),
            test: Some(executable.test),
        };
        let new = lookup_artifact(&files.artifacts, Path::new(&executable.path), hint)
            .ok_or_else(|| Failure::tool(format!("{}: no replayed output", executable.path)))?;
        executable.path = new.display().to_string();
    }
    build.dylib_files = build
        .dylib_files
        .iter()
        .map(|file| redirected_dylib(files, build, file))
        .collect();
    Ok(())
}

fn redirected_dylib(files: &Files, build: &Build, file: &PathBuf) -> PathBuf {
    let hint = build
        .dylib_origins
        .get(file)
        .map_or_else(ArtifactHint::default, |origin| ArtifactHint {
            target: Some(&origin.target),
            manifest_dir: origin.manifest_dir.as_deref(),
            test: origin.test,
        });
    lookup_artifact(&files.artifacts, file, hint)
        .unwrap_or(file)
        .clone()
}
