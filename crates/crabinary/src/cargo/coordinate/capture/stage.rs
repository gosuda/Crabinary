//! Verified executable staging that preserves executable-relative shared library and resource layouts.

use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};

use platform::fs::ContainedDirectory;
use receipt::mac::KEY_LEN;

use super::super::super::runner::normalize_lexical_path;
use super::super::super::verify::{VerifiedArtifactFile, is_authenticated_neighbor_output};
use super::StageRemap;

const MAX_MIRROR_DEPTH: usize = 32;

const SKIPPED_DIRS: [&str; 6] = [
    "incremental",
    ".fingerprint",
    "build",
    "crabinary",
    "no-store",
    "run-stage",
];

#[derive(Clone, Copy)]
pub(super) struct StageAuth<'a> {
    pub(super) receipts_dir: &'a Path,
    pub(super) key: &'a [u8; KEY_LEN],
}

#[derive(Default)]
pub(super) struct StagedProfiles {
    roots: BTreeMap<PathBuf, (String, PathBuf)>,
    staged_exes: BTreeMap<PathBuf, (PathBuf, StageRemap)>,
    next_id: usize,
}

pub(super) fn resolve_or_stage_exec(
    stage_handle: &ContainedDirectory,
    stage_path: &Path,
    pid: u32,
    item: &VerifiedArtifactFile,
    all_files: &[VerifiedArtifactFile],
    auth: StageAuth<'_>,
    state: (&mut StagedProfiles, &mut Vec<File>),
) -> io::Result<(PathBuf, StageRemap)> {
    if artifact_can_execute_from_descriptor(item) {
        match platform::process::process_descriptor_path(pid, &item.file) {
            Ok(fd_path) => return Ok((fd_path, None)),
            Err(err) if err.kind() == io::ErrorKind::Unsupported => {}
            Err(err) => return Err(err),
        }
    }
    stage_verified_copy(stage_handle, stage_path, item, all_files, auth, state)
}

fn artifact_can_execute_from_descriptor(item: &VerifiedArtifactFile) -> bool {
    item.file
        .metadata()
        .is_ok_and(|meta| platform::fs::ensure_trusted_artifact(&item.path, &meta).is_ok())
}

pub(super) fn stage_verified_copy(
    stage_handle: &ContainedDirectory,
    stage_path: &Path,
    item: &VerifiedArtifactFile,
    all_files: &[VerifiedArtifactFile],
    auth: StageAuth<'_>,
    state: (&mut StagedProfiles, &mut Vec<File>),
) -> io::Result<(PathBuf, StageRemap)> {
    let (profiles, staged_locks) = state;
    let target_exe_abs = normalize_target_path(&item.path);
    if let Some(existing) = profiles.staged_exes.get(&target_exe_abs) {
        return Ok(existing.clone());
    }
    let exe_name = item
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bin");
    let (layout_root, nested_subdir) = detect_profile_layout(&item.path);
    let (slot_contained, slot_path, remap) = prepare_profile_slot(
        stage_handle,
        stage_path,
        layout_root,
        all_files,
        auth,
        profiles,
    )?;
    let (exe_dir, exe_dir_path) = match nested_subdir {
        Some(sub) => (slot_contained.ensure_child(sub)?, slot_path.join(sub)),
        None => (slot_contained, slot_path),
    };
    let _ = exe_dir.write_atomic_file(exe_name, &item.bytes)?;
    let staged_exe = exe_dir_path.join(exe_name);
    platform::fs::mark_executable(&staged_exe)?;
    staged_locks.push(platform::fs::open_library(&staged_exe)?);
    let result = (staged_exe, remap);
    profiles.staged_exes.insert(target_exe_abs, result.clone());
    Ok(result)
}

fn prepare_profile_slot(
    stage_handle: &ContainedDirectory,
    stage_path: &Path,
    layout_root: Option<&Path>,
    all_files: &[VerifiedArtifactFile],
    auth: StageAuth<'_>,
    profiles: &mut StagedProfiles,
) -> io::Result<(ContainedDirectory, PathBuf, StageRemap)> {
    let Some(raw_root) = layout_root else {
        let slot_name = format!("standalone-{}", profiles.next_id);
        profiles.next_id += 1;
        let slot_contained = stage_handle.ensure_child(&slot_name)?;
        return Ok((slot_contained, stage_path.join(slot_name), None));
    };
    let norm_root = normalize_target_path(raw_root);
    if let Some((slot_name, slot_path)) = profiles.roots.get(&norm_root) {
        let slot_contained = stage_handle.ensure_child(slot_name)?;
        let remap = Some((norm_root, slot_path.clone()));
        return Ok((slot_contained, slot_path.clone(), remap));
    }
    let slot_name = format!("profile-{}", profiles.next_id);
    profiles.next_id += 1;
    let slot_contained = stage_handle.ensure_child(&slot_name)?;
    let slot_path = stage_path.join(&slot_name);
    mirror_neighbor_tree(&norm_root, &slot_contained, &slot_path, all_files, auth, 0);
    profiles
        .roots
        .insert(norm_root.clone(), (slot_name, slot_path.clone()));
    let remap = Some((norm_root, slot_path.clone()));
    Ok((slot_contained, slot_path, remap))
}

fn detect_profile_layout(exe_path: &Path) -> (Option<&Path>, Option<&str>) {
    let Some(parent) = exe_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return (None, None);
    };
    if let Some(dir_name) = parent.file_name().and_then(|n| n.to_str())
        && matches!(dir_name, "deps" | "examples")
        && let Some(grandparent) = parent.parent().filter(|p| !p.as_os_str().is_empty())
    {
        return (Some(grandparent), Some(dir_name));
    }
    (Some(parent), None)
}

fn normalize_target_path(path: &Path) -> PathBuf {
    let base = platform::process::working_directory()
        .map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path));
    normalize_lexical_path(&base)
}

fn mirror_neighbor_tree(
    src_dir: &Path,
    dst_contained: &ContainedDirectory,
    dst_path: &Path,
    all_files: &[VerifiedArtifactFile],
    auth: StageAuth<'_>,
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
            auth,
            depth,
        );
    }
}

fn mirror_one_neighbor_entry(
    entry_path: &Path,
    dst: (&ContainedDirectory, &Path),
    all_files: &[VerifiedArtifactFile],
    auth: StageAuth<'_>,
    depth: usize,
) {
    let (dst_contained, dst_path) = dst;
    let Some(name) = entry_path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if (depth == 0 && SKIPPED_DIRS.contains(&name))
        || name.starts_with(".tmp-")
        || is_build_only_ext(entry_path)
    {
        return;
    }
    let entry_abs = normalize_target_path(entry_path);
    if let Some(verified) = find_verified_bytes(&entry_abs, all_files) {
        if looks_like_shared_library(name) {
            let _ = write_staged_neighbor_bytes(dst_contained, dst_path, name, verified, true);
        }
        return;
    }
    let Ok(link_meta) = fs::symlink_metadata(entry_path) else {
        return;
    };
    if !platform::fs::is_owned_by_effective_user(&link_meta) {
        return;
    }
    mirror_owned_fs_node(entry_path, &link_meta, name, dst, (all_files, auth, depth));
}

fn mirror_owned_fs_node(
    entry_path: &Path,
    link_meta: &fs::Metadata,
    name: &str,
    dst: (&ContainedDirectory, &Path),
    recurse_ctx: (&[VerifiedArtifactFile], StageAuth<'_>, usize),
) {
    let (dst_contained, dst_path) = dst;
    let (all_files, auth, depth) = recurse_ctx;
    if link_meta.file_type().is_symlink() {
        mirror_local_relative_symlink(entry_path, &dst_path.join(name), auth);
        return;
    }
    if link_meta.is_dir() && depth < MAX_MIRROR_DEPTH {
        if let Ok(sub_contained) = dst_contained.ensure_child(name) {
            mirror_neighbor_tree(
                entry_path,
                &sub_contained,
                &dst_path.join(name),
                all_files,
                auth,
                depth + 1,
            );
        }
        return;
    }
    if link_meta.is_file()
        && let Ok((bytes, is_exec)) = read_trusted_neighbor_file(entry_path, name, auth)
    {
        let _ = write_staged_neighbor_bytes(dst_contained, dst_path, name, &bytes, is_exec);
    }
}

fn read_trusted_neighbor_file(
    path: &Path,
    name: &str,
    auth: StageAuth<'_>,
) -> io::Result<(Vec<u8>, bool)> {
    let mut file = platform::fs::open_library(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || !platform::fs::is_owned_by_effective_user(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "untrusted neighbor file owner",
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    let owner_only = platform::fs::verify_owner_only_file(path, &meta).is_ok();
    if !owner_only && !is_authenticated_neighbor_output(auth.receipts_dir, auth.key, &meta, &bytes)
    {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "shared-writable neighbor lacks active receipt authentication",
        ));
    }
    let is_exec = platform::artifact::is_executable(&meta) || looks_like_shared_library(name);
    Ok((bytes, is_exec))
}

fn write_staged_neighbor_bytes(
    dst_contained: &ContainedDirectory,
    dst_path: &Path,
    name: &str,
    bytes: &[u8],
    mark_exec: bool,
) -> io::Result<()> {
    let _ = dst_contained.write_atomic_file(name, bytes)?;
    if mark_exec {
        let _ = platform::fs::mark_executable(&dst_path.join(name));
    }
    Ok(())
}

fn looks_like_shared_library(name: &str) -> bool {
    name.contains(".so")
        || Path::new(name)
            .extension()
            .and_then(|ext| ext.to_str())
            .is_some_and(|ext| ext.eq_ignore_ascii_case("dylib") || ext.eq_ignore_ascii_case("dll"))
}

fn mirror_local_relative_symlink(src_link: &Path, dst_link: &Path, auth: StageAuth<'_>) {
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
    let resolved = parent.join(&target);
    let target_name = resolved
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or_default();
    if read_trusted_neighbor_file(&resolved, target_name, auth).is_ok() {
        let _ = platform::fs::symlink(&target, dst_link);
    }
}

fn find_verified_bytes<'a>(
    entry_abs: &Path,
    all_files: &'a [VerifiedArtifactFile],
) -> Option<&'a [u8]> {
    all_files
        .iter()
        .find(|item| normalize_target_path(&item.path) == entry_abs)
        .map(|item| item.bytes.as_slice())
}

fn is_build_only_ext(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("rlib" | "rmeta" | "d" | "pdb" | "o")
    )
}
