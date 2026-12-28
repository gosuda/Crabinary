//! Verified executable staging that preserves executable-relative shared library and resource layouts.

use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};

use platform::fs::ContainedDirectory;

use super::super::super::runner::normalize_lexical_path;
use super::super::super::verify::VerifiedArtifactFile;

const SKIPPED_DIRS: [&str; 6] = [
    "incremental",
    ".fingerprint",
    "build",
    "crabinary",
    "no-store",
    "run-stage",
];

pub(super) fn resolve_or_stage_exec(
    stage_handle: &ContainedDirectory,
    stage_path: &Path,
    pid: u32,
    slot: usize,
    item: &VerifiedArtifactFile,
    all_files: &[VerifiedArtifactFile],
    staged_locks: &mut Vec<File>,
) -> io::Result<PathBuf> {
    if artifact_can_execute_from_descriptor(item) {
        match platform::process::process_descriptor_path(pid, &item.file) {
            Ok(fd_path) => return Ok(fd_path),
            Err(err) if err.kind() == io::ErrorKind::Unsupported => {}
            Err(err) => return Err(err),
        }
    }
    stage_verified_copy(
        stage_handle,
        stage_path,
        slot,
        item,
        all_files,
        staged_locks,
    )
}

fn artifact_can_execute_from_descriptor(item: &VerifiedArtifactFile) -> bool {
    item.file
        .metadata()
        .is_ok_and(|meta| platform::fs::ensure_trusted_artifact(&item.path, &meta).is_ok())
}

pub(super) fn stage_verified_copy(
    stage_handle: &ContainedDirectory,
    stage_path: &Path,
    slot: usize,
    item: &VerifiedArtifactFile,
    all_files: &[VerifiedArtifactFile],
    staged_locks: &mut Vec<File>,
) -> io::Result<PathBuf> {
    let slot_name = format!("bin-{slot}");
    let slot_contained = stage_handle.ensure_child(&slot_name)?;
    let slot_path = stage_path.join(&slot_name);
    let exe_name = item
        .path
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("bin");
    let (layout_root, nested_subdir) = detect_profile_layout(&item.path);
    let target_exe_abs = normalize_target_path(&item.path);
    if let Some(root) = layout_root {
        mirror_neighbor_tree(
            root,
            &slot_contained,
            &slot_path,
            &target_exe_abs,
            all_files,
            0,
        );
    }
    let (exe_dir, exe_dir_path) = match nested_subdir {
        Some(sub) => (slot_contained.ensure_child(sub)?, slot_path.join(sub)),
        None => (slot_contained, slot_path),
    };
    let _ = exe_dir.write_atomic_file(exe_name, &item.bytes)?;
    let staged_exe = exe_dir_path.join(exe_name);
    platform::fs::mark_executable(&staged_exe)?;
    staged_locks.push(platform::fs::open_library(&staged_exe)?);
    Ok(staged_exe)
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
    skip_exe_abs: &Path,
    all_files: &[VerifiedArtifactFile],
    depth: usize,
) {
    if depth > 1 {
        return;
    }
    let Ok(entries) = fs::read_dir(src_dir) else {
        return;
    };
    for entry in entries.flatten() {
        mirror_one_neighbor_entry(
            &entry.path(),
            dst_contained,
            dst_path,
            skip_exe_abs,
            all_files,
            depth,
        );
    }
}

fn mirror_one_neighbor_entry(
    entry_path: &Path,
    dst_contained: &ContainedDirectory,
    dst_path: &Path,
    skip_exe_abs: &Path,
    all_files: &[VerifiedArtifactFile],
    depth: usize,
) {
    let Some(name) = entry_path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if SKIPPED_DIRS.contains(&name) || name.starts_with(".tmp-") || is_build_only_ext(entry_path) {
        return;
    }
    let entry_abs = normalize_target_path(entry_path);
    if entry_abs == skip_exe_abs {
        return;
    }
    if let Some(verified) = find_verified_bytes(&entry_abs, all_files) {
        let _ = write_staged_neighbor_bytes(dst_contained, dst_path, name, verified);
        return;
    }
    let Ok(link_meta) = fs::symlink_metadata(entry_path) else {
        return;
    };
    if !platform::fs::is_owned_by_effective_user(&link_meta) {
        return;
    }
    mirror_owned_fs_node(
        entry_path,
        &link_meta,
        name,
        (dst_contained, dst_path),
        (skip_exe_abs, all_files, depth),
    );
}

fn mirror_owned_fs_node(
    entry_path: &Path,
    link_meta: &fs::Metadata,
    name: &str,
    dst: (&ContainedDirectory, &Path),
    recurse_ctx: (&Path, &[VerifiedArtifactFile], usize),
) {
    let (dst_contained, dst_path) = dst;
    let (skip_exe_abs, all_files, depth) = recurse_ctx;
    if link_meta.file_type().is_symlink() {
        mirror_local_relative_symlink(entry_path, &dst_path.join(name));
        return;
    }
    if link_meta.is_dir() && depth == 0 {
        if let Ok(sub_contained) = dst_contained.ensure_child(name) {
            mirror_neighbor_tree(
                entry_path,
                &sub_contained,
                &dst_path.join(name),
                skip_exe_abs,
                all_files,
                depth + 1,
            );
        }
        return;
    }
    if link_meta.is_file()
        && let Ok(bytes) = read_owned_regular_file(entry_path)
    {
        let _ = write_staged_neighbor_bytes(dst_contained, dst_path, name, &bytes);
    }
}

fn read_owned_regular_file(path: &Path) -> io::Result<Vec<u8>> {
    let mut file = platform::fs::open_library(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() || !platform::fs::is_owned_by_effective_user(&meta) {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "untrusted neighbor file",
        ));
    }
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok(bytes)
}

fn write_staged_neighbor_bytes(
    dst_contained: &ContainedDirectory,
    dst_path: &Path,
    name: &str,
    bytes: &[u8],
) -> io::Result<()> {
    let _ = dst_contained.write_atomic_file(name, bytes)?;
    if looks_like_shared_library(name) {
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

fn mirror_local_relative_symlink(src_link: &Path, dst_link: &Path) {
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
    if let Ok(target_meta) = fs::symlink_metadata(parent.join(&target))
        && target_meta.is_file()
        && platform::fs::is_owned_by_effective_user(&target_meta)
    {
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
