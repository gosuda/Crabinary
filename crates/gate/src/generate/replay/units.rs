//! Candidate unit matching and replayed output tracking for `Kind::Crate`
//! forced replay (D51).

use std::path::{Path, PathBuf};

use platform::artifact::{FileIdentity, file_identity};

use super::record::{RecordedInvocation, decode_recorded_path};
use super::redirect::ReplayMap;
use crate::corpus::output::{Artifact, Build};
use crate::failure::Failure;

pub(super) struct MatchedUnit<'a> {
    pub(super) invocation: &'a RecordedInvocation,
    pub(super) artifact: &'a Artifact,
}

fn manifest_in_case(manifest_path: &str, case_root: &Path) -> bool {
    let manifest = Path::new(manifest_path);
    if manifest.starts_with(case_root) {
        return true;
    }
    let Ok(canon_manifest) = manifest.canonicalize() else {
        return false;
    };
    let Ok(canon_root) = case_root.canonicalize() else {
        return false;
    };
    canon_manifest.starts_with(canon_root)
}

fn identity_of(path: &Path) -> Option<FileIdentity> {
    path.metadata()
        .ok()
        .and_then(|meta| file_identity(&meta).ok())
}

fn invocation_matches_artifact(invocation: &RecordedInvocation, artifact: &Artifact) -> bool {
    let rec_paths: Vec<PathBuf> = invocation
        .outputs
        .iter()
        .filter_map(|raw| decode_recorded_path(raw).ok())
        .collect();
    let rec_ids: Vec<FileIdentity> = rec_paths
        .iter()
        .filter_map(|path| identity_of(path))
        .collect();
    artifact
        .filenames
        .iter()
        .chain(artifact.executable.iter())
        .any(|name| matches_recorded_output(Path::new(name), &rec_paths, &rec_ids))
}

fn matches_recorded_output(target: &Path, rec_paths: &[PathBuf], rec_ids: &[FileIdentity]) -> bool {
    if rec_paths.iter().any(|path| path == target) {
        return true;
    }
    identity_of(target).is_some_and(|id| rec_ids.contains(&id))
}

fn is_candidate_artifact(artifact: &Artifact, case_root: &Path) -> bool {
    let custom_build = artifact
        .target
        .kind
        .iter()
        .any(|kind| kind == "custom-build");
    !custom_build && manifest_in_case(&artifact.manifest_path, case_root)
}

/// Selects and orders the non-build-script candidate units of the unpacked case
/// crate in Cargo's topological completion order.
pub(super) fn match_candidate_units<'a>(
    build: &'a Build,
    invocations: &'a [RecordedInvocation],
    case_root: &Path,
) -> Result<Vec<MatchedUnit<'a>>, Failure> {
    let mut used = vec![false; invocations.len()];
    let mut matched = Vec::new();
    for artifact in &build.artifacts {
        if !is_candidate_artifact(artifact, case_root) {
            continue;
        }
        let invocation = take_matching_invocation(invocations, &mut used, artifact)?;
        matched.push(MatchedUnit {
            invocation,
            artifact,
        });
    }
    if matched.is_empty() {
        return Err(Failure::tool("Cargo case produced zero candidate units"));
    }
    Ok(matched)
}

fn take_matching_invocation<'a>(
    invocations: &'a [RecordedInvocation],
    used: &mut [bool],
    artifact: &Artifact,
) -> Result<&'a RecordedInvocation, Failure> {
    let found = invocations
        .iter()
        .enumerate()
        .find(|(idx, inv)| !used[*idx] && invocation_matches_artifact(inv, artifact));
    let Some((idx, invocation)) = found else {
        return Err(Failure::tool(format!(
            "missing recorded compiler invocation for target {}",
            artifact.target.name
        )));
    };
    used[idx] = true;
    Ok(invocation)
}

pub(super) fn record_unit_outputs(
    map: &mut ReplayMap,
    invocation: &RecordedInvocation,
    artifact: &Artifact,
    priv_dir: &Path,
) {
    if let Some(raw_dir) = &invocation.out_dir
        && let Ok(old_dir) = decode_recorded_path(raw_dir)
    {
        map.add_dir(old_dir, priv_dir.to_path_buf());
    }
    let pairs = record_direct_outputs(map, &invocation.outputs, priv_dir);
    for uplifted in artifact.filenames.iter().chain(artifact.executable.iter()) {
        record_uplifted_output(map, Path::new(uplifted), &pairs, priv_dir);
    }
}

fn record_direct_outputs(
    map: &mut ReplayMap,
    outputs: &[Vec<u8>],
    priv_dir: &Path,
) -> Vec<(PathBuf, PathBuf)> {
    let mut pairs = Vec::new();
    for raw_out in outputs {
        let Ok(old_out) = decode_recorded_path(raw_out) else {
            continue;
        };
        let Some(name) = old_out.file_name() else {
            continue;
        };
        if let Some(parent) = old_out.parent() {
            map.add_dir(parent.to_path_buf(), priv_dir.to_path_buf());
        }
        let new_out = priv_dir.join(name);
        map.files.insert(old_out.clone(), new_out.clone());
        pairs.push((old_out, new_out));
    }
    pairs
}

fn record_uplifted_output(
    map: &mut ReplayMap,
    old_path: &Path,
    pairs: &[(PathBuf, PathBuf)],
    priv_dir: &Path,
) {
    let mapped = match_uplifted(old_path, pairs, priv_dir);
    if old_path.file_name() == mapped.file_name()
        && let (Some(parent), Some(mapped_dir)) = (old_path.parent(), mapped.parent())
    {
        map.add_dir(parent.to_path_buf(), mapped_dir.to_path_buf());
    }
    map.files.insert(old_path.to_path_buf(), mapped);
}

fn match_uplifted(old_path: &Path, pairs: &[(PathBuf, PathBuf)], priv_dir: &Path) -> PathBuf {
    if let Some(id) = identity_of(old_path)
        && let Some((_, replayed)) = pairs.iter().find(|(orig, _)| identity_of(orig) == Some(id))
    {
        return replayed.clone();
    }
    old_path
        .file_name()
        .map_or_else(|| old_path.to_path_buf(), |name| priv_dir.join(name))
}

pub(super) fn remap_build_for_replay(build: &Build, map: &ReplayMap) -> (Build, Vec<PathBuf>) {
    let mut remapped = build.clone();
    for exe in &mut remapped.executables {
        let mapped = map.remap_file(Path::new(&exe.path));
        exe.path = mapped.display().to_string();
    }
    let mut extra_dirs = Vec::new();
    remapped.dylib_files = build
        .dylib_files
        .iter()
        .map(|path| {
            let mapped = map.remap_file(path);
            if let Some(parent) = mapped.parent() {
                extra_dirs.push(parent.to_path_buf());
            }
            mapped
        })
        .collect();
    extra_dirs.sort();
    extra_dirs.dedup();
    (remapped, extra_dirs)
}
