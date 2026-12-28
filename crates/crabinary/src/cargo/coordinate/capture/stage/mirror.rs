//! Bounded recursive neighbor mirroring for private executable staging.

use std::collections::BTreeMap;
use std::fs;
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};

use platform::fs::ContainedDirectory;

use super::super::super::super::verify::VerifiedArtifactFile;
use super::normalize_target_path;

const MAX_MIRROR_DEPTH: usize = 16;

const SKIPPED_ROOT_DIRS: [&str; 6] = [
    "incremental",
    ".fingerprint",
    "build",
    "crabinary",
    "no-store",
    "run-stage",
];

pub(super) fn mirror_neighbor_tree(
    src_dir: &Path,
    dst_contained: &ContainedDirectory,
    dst_path: &Path,
    all_files: &[VerifiedArtifactFile],
    staged_files: &mut BTreeMap<PathBuf, PathBuf>,
    depth: usize,
) {
    if depth > MAX_MIRROR_DEPTH {
        return;
    }
    let Ok(entries) = fs::read_dir(src_dir) else {
        return;
    };
    for entry in entries.flatten() {
        mirror_one_neighbor_entry(
            &entry.path(),
            (dst_contained, dst_path),
            all_files,
            staged_files,
            depth,
        );
    }
}

fn mirror_one_neighbor_entry(
    entry_path: &Path,
    dst: (&ContainedDirectory, &Path),
    all_files: &[VerifiedArtifactFile],
    staged_files: &mut BTreeMap<PathBuf, PathBuf>,
    depth: usize,
) {
    let (dst_contained, dst_path) = dst;
    let Some(name) = entry_path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if should_skip_entry(entry_path, name, depth) {
        return;
    }
    let entry_abs = normalize_target_path(entry_path);
    if let Some(verified) = find_verified_artifact(&entry_abs, all_files) {
        let is_exec = verified
            .file
            .metadata()
            .is_ok_and(|meta| platform::fs::is_executable(&meta));
        if let Ok(staged_path) =
            write_staged_neighbor_bytes(dst_contained, dst_path, name, &verified.bytes, is_exec)
        {
            staged_files.insert(entry_abs, staged_path);
        }
        return;
    }
    let Ok(link_meta) = fs::symlink_metadata(entry_path) else {
        return;
    };
    if !platform::fs::is_owned_by_effective_user(&link_meta) {
        return;
    }
    mirror_unindexed_node(
        entry_path,
        &link_meta,
        name,
        dst,
        (all_files, staged_files, depth),
    );
}

fn should_skip_entry(entry_path: &Path, name: &str, depth: usize) -> bool {
    (depth == 0 && SKIPPED_ROOT_DIRS.contains(&name))
        || name.starts_with(".tmp-")
        || is_build_only_ext(entry_path)
}

fn mirror_unindexed_node(
    entry_path: &Path,
    link_meta: &fs::Metadata,
    name: &str,
    dst: (&ContainedDirectory, &Path),
    ctx: (
        &[VerifiedArtifactFile],
        &mut BTreeMap<PathBuf, PathBuf>,
        usize,
    ),
) {
    let (dst_contained, dst_path) = dst;
    let (all_files, staged_files, depth) = ctx;
    if link_meta.file_type().is_symlink() {
        mirror_local_relative_symlink(entry_path, &dst_path.join(name), all_files);
        return;
    }
    if link_meta.is_dir() {
        if let Ok(sub_contained) = dst_contained.ensure_child(name) {
            mirror_neighbor_tree(
                entry_path,
                &sub_contained,
                &dst_path.join(name),
                all_files,
                staged_files,
                depth + 1,
            );
        }
        return;
    }
    if link_meta.is_file()
        && let Ok((bytes, is_exec)) = read_private_neighbor_file(entry_path)
    {
        let _ = write_staged_neighbor_bytes(dst_contained, dst_path, name, &bytes, is_exec);
    }
}

fn read_private_neighbor_file(path: &Path) -> io::Result<(Vec<u8>, bool)> {
    let mut file = platform::fs::open_library(path)?;
    let meta = file.metadata()?;
    platform::fs::verify_private_neighbor_file(path, &meta)?;
    let is_exec = platform::fs::is_executable(&meta);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((bytes, is_exec))
}

fn write_staged_neighbor_bytes(
    dst_contained: &ContainedDirectory,
    dst_path: &Path,
    name: &str,
    bytes: &[u8],
    source_is_executable: bool,
) -> io::Result<PathBuf> {
    let _ = dst_contained.write_atomic_file(name, bytes)?;
    let target = dst_path.join(name);
    if source_is_executable || looks_like_shared_library(name) {
        let _ = platform::fs::mark_executable(&target);
    }
    Ok(target)
}

fn looks_like_shared_library(name: &str) -> bool {
    name.contains(".so")
        || Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dylib") || ext.eq_ignore_ascii_case("dll"))
}

fn mirror_local_relative_symlink(
    src_link: &Path,
    dst_link: &Path,
    all_files: &[VerifiedArtifactFile],
) {
    let Ok(target) = fs::read_link(src_link) else {
        return;
    };
    if target.is_absolute()
        || !target
            .components()
            .all(|comp| matches!(comp, Component::Normal(_)))
    {
        return;
    }
    let Some(parent) = src_link.parent() else {
        return;
    };
    let resolved_target = parent.join(&target);
    let target_abs = normalize_target_path(&resolved_target);
    let trusted_target = find_verified_artifact(&target_abs, all_files).is_some()
        || fs::symlink_metadata(&resolved_target).is_ok_and(|meta| {
            platform::fs::verify_private_neighbor_file(&resolved_target, &meta).is_ok()
        });
    if trusted_target {
        let _ = platform::fs::symlink(&target, dst_link);
    }
}

fn find_verified_artifact<'a>(
    entry_abs: &Path,
    all_files: &'a [VerifiedArtifactFile],
) -> Option<&'a VerifiedArtifactFile> {
    all_files
        .iter()
        .find(|item| normalize_target_path(&item.path) == entry_abs)
}

fn is_build_only_ext(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("rlib" | "rmeta" | "d" | "pdb" | "o")
    )
}
