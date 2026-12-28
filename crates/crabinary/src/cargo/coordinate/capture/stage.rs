//! Verified executable staging that preserves executable-relative shared library and resource layouts.

use std::collections::{BTreeMap, BTreeSet};
use std::fs::{self, File};
use std::io::{self, Read as _};
use std::path::{Component, Path, PathBuf};

use platform::fs::ContainedDirectory;

use super::super::super::runner::normalize_lexical_path;
use super::super::super::verify::VerifiedArtifactFile;

const MAX_STAGE_MIRROR_DEPTH: usize = 16;
const SKIPPED_DIRS: [&str; 6] = [
    "incremental",
    ".fingerprint",
    "build",
    "crabinary",
    "no-store",
    "run-stage",
];

pub(super) struct ProfileStager<'a> {
    stage_handle: &'a ContainedDirectory,
    stage_path: &'a Path,
    all_files: &'a [VerifiedArtifactFile],
    verified_paths: BTreeSet<PathBuf>,
    staged_roots: BTreeMap<PathBuf, usize>,
    staged_artifacts: BTreeMap<PathBuf, PathBuf>,
}

impl<'a> ProfileStager<'a> {
    pub(super) fn new(
        stage_handle: &'a ContainedDirectory,
        stage_path: &'a Path,
        all_files: &'a [VerifiedArtifactFile],
    ) -> Self {
        let verified_paths = all_files
            .iter()
            .map(|item| normalize_target_path(&item.path))
            .collect();
        Self {
            stage_handle,
            stage_path,
            all_files,
            verified_paths,
            staged_roots: BTreeMap::new(),
            staged_artifacts: BTreeMap::new(),
        }
    }

    pub(super) fn resolve_or_stage_exec(
        &mut self,
        pid: u32,
        slot: usize,
        item: &VerifiedArtifactFile,
        staged_locks: &mut Vec<File>,
    ) -> io::Result<PathBuf> {
        if let Some(fd_path) = try_descriptor_exec_path(pid, item)? {
            return Ok(fd_path);
        }
        self.stage_verified_copy(slot, item, staged_locks)
    }

    pub(super) fn stage_verified_copy(
        &mut self,
        slot: usize,
        item: &VerifiedArtifactFile,
        staged_locks: &mut Vec<File>,
    ) -> io::Result<PathBuf> {
        let item_abs = normalize_target_path(&item.path);
        if let Some(existing) = self.staged_artifacts.get(&item_abs) {
            return Ok(existing.clone());
        }
        let Some(raw_root) = detect_profile_layout(&item.path).0 else {
            return self.stage_isolated_binary(slot, item, &item_abs, staged_locks);
        };
        let root_abs = normalize_target_path(raw_root);
        if !self.staged_roots.contains_key(&root_abs) {
            self.materialize_profile_root(raw_root, &root_abs, staged_locks)?;
        }
        match self.staged_artifacts.get(&item_abs) {
            Some(staged) => Ok(staged.clone()),
            None => self.stage_isolated_binary(slot, item, &item_abs, staged_locks),
        }
    }

    fn materialize_profile_root(
        &mut self,
        raw_root: &Path,
        root_abs: &Path,
        staged_locks: &mut Vec<File>,
    ) -> io::Result<()> {
        let profile_idx = self.staged_roots.len();
        let slot_name = format!("profile-{profile_idx}");
        let slot_contained = self.stage_handle.ensure_child(&slot_name)?;
        let slot_path = self.stage_path.join(&slot_name);
        mirror_neighbor_tree(
            raw_root,
            &slot_contained,
            &slot_path,
            &self.verified_paths,
            0,
        );
        for candidate in self.all_files {
            self.write_verified_if_in_root(
                (&slot_contained, &slot_path),
                root_abs,
                candidate,
                staged_locks,
            )?;
        }
        self.staged_roots
            .insert(root_abs.to_path_buf(), profile_idx);
        Ok(())
    }

    fn write_verified_if_in_root(
        &mut self,
        slot: (&ContainedDirectory, &Path),
        root_abs: &Path,
        candidate: &VerifiedArtifactFile,
        staged_locks: &mut Vec<File>,
    ) -> io::Result<()> {
        let (cand_root, nested_subdir) = detect_profile_layout(&candidate.path);
        if cand_root.is_none_or(|r| normalize_target_path(r) != root_abs) {
            return Ok(());
        }
        let cand_abs = normalize_target_path(&candidate.path);
        if self.staged_artifacts.contains_key(&cand_abs) {
            return Ok(());
        }
        let (slot_contained, slot_path) = slot;
        let exe_name = artifact_file_name(&candidate.path);
        let staged_exe = match nested_subdir {
            Some(sub) => write_executable_and_lock(
                &slot_contained.ensure_child(sub)?,
                &slot_path.join(sub),
                exe_name,
                &candidate.bytes,
                staged_locks,
            )?,
            None => write_executable_and_lock(
                slot_contained,
                slot_path,
                exe_name,
                &candidate.bytes,
                staged_locks,
            )?,
        };
        self.staged_artifacts.insert(cand_abs, staged_exe);
        Ok(())
    }

    fn stage_isolated_binary(
        &mut self,
        slot: usize,
        item: &VerifiedArtifactFile,
        item_abs: &Path,
        staged_locks: &mut Vec<File>,
    ) -> io::Result<PathBuf> {
        let slot_name = format!("bin-{slot}");
        let slot_contained = self.stage_handle.ensure_child(&slot_name)?;
        let slot_path = self.stage_path.join(&slot_name);
        let staged_exe = write_executable_and_lock(
            &slot_contained,
            &slot_path,
            artifact_file_name(&item.path),
            &item.bytes,
            staged_locks,
        )?;
        self.staged_artifacts
            .insert(item_abs.to_path_buf(), staged_exe.clone());
        Ok(staged_exe)
    }
}

fn try_descriptor_exec_path(pid: u32, item: &VerifiedArtifactFile) -> io::Result<Option<PathBuf>> {
    if !artifact_can_execute_from_descriptor(item) {
        return Ok(None);
    }
    match platform::process::process_descriptor_path(pid, &item.file) {
        Ok(fd_path) => Ok(Some(fd_path)),
        Err(err) if err.kind() == io::ErrorKind::Unsupported => Ok(None),
        Err(err) => Err(err),
    }
}

fn artifact_file_name(path: &Path) -> &str {
    path.file_name().and_then(|n| n.to_str()).unwrap_or("bin")
}

fn write_executable_and_lock(
    dir: &ContainedDirectory,
    dir_path: &Path,
    name: &str,
    bytes: &[u8],
    staged_locks: &mut Vec<File>,
) -> io::Result<PathBuf> {
    let _ = dir.write_atomic_file(name, bytes)?;
    let staged_exe = dir_path.join(name);
    platform::fs::mark_executable(&staged_exe)?;
    staged_locks.push(platform::fs::open_library(&staged_exe)?);
    Ok(staged_exe)
}

fn artifact_can_execute_from_descriptor(item: &VerifiedArtifactFile) -> bool {
    item.file
        .metadata()
        .is_ok_and(|meta| platform::fs::ensure_trusted_artifact(&item.path, &meta).is_ok())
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
    verified_paths: &BTreeSet<PathBuf>,
    depth: usize,
) {
    if depth > MAX_STAGE_MIRROR_DEPTH {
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
            verified_paths,
            depth,
        );
    }
}

fn mirror_one_neighbor_entry(
    entry_path: &Path,
    dst_contained: &ContainedDirectory,
    dst_path: &Path,
    verified_paths: &BTreeSet<PathBuf>,
    depth: usize,
) {
    let Some(name) = entry_path.file_name().and_then(|n| n.to_str()) else {
        return;
    };
    if SKIPPED_DIRS.contains(&name) || name.starts_with(".tmp-") || is_build_only_ext(entry_path) {
        return;
    }
    if verified_paths.contains(&normalize_target_path(entry_path)) {
        return;
    }
    let Ok(link_meta) = fs::symlink_metadata(entry_path) else {
        return;
    };
    if platform::fs::is_owned_by_effective_user(&link_meta) {
        mirror_owned_fs_node(
            entry_path,
            &link_meta,
            name,
            (dst_contained, dst_path),
            (verified_paths, depth),
        );
    }
}

fn mirror_owned_fs_node(
    entry_path: &Path,
    link_meta: &fs::Metadata,
    name: &str,
    dst: (&ContainedDirectory, &Path),
    recurse_ctx: (&BTreeSet<PathBuf>, usize),
) {
    let (dst_contained, dst_path) = dst;
    let (verified_paths, depth) = recurse_ctx;
    if link_meta.file_type().is_symlink() {
        mirror_local_relative_symlink(entry_path, &dst_path.join(name), verified_paths);
        return;
    }
    if link_meta.is_dir()
        && depth < MAX_STAGE_MIRROR_DEPTH
        && is_trusted_neighbor_dir(entry_path, link_meta)
    {
        if let Ok(sub_contained) = dst_contained.ensure_child(name) {
            mirror_neighbor_tree(
                entry_path,
                &sub_contained,
                &dst_path.join(name),
                verified_paths,
                depth + 1,
            );
        }
        return;
    }
    if link_meta.is_file()
        && let Ok((bytes, preserve_exec)) = read_trusted_neighbor_file(entry_path)
    {
        let _ = write_staged_neighbor_bytes(dst_contained, dst_path, name, &bytes, preserve_exec);
    }
}

fn is_trusted_neighbor_dir(dir_path: &Path, link_meta: &fs::Metadata) -> bool {
    platform::fs::is_owner_only_writable(link_meta)
        && platform::fs::ensure_trusted_temp_parent(dir_path).is_ok()
}

fn read_trusted_neighbor_file(path: &Path) -> io::Result<(Vec<u8>, bool)> {
    let mut file = platform::fs::open_library(path)?;
    let meta = file.metadata()?;
    if !meta.is_file() {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "untrusted neighbor file",
        ));
    }
    platform::fs::ensure_trusted_artifact(path, &meta)?;
    let preserve_exec = platform::fs::is_executable_metadata(&meta);
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((bytes, preserve_exec))
}

fn write_staged_neighbor_bytes(
    dst_contained: &ContainedDirectory,
    dst_path: &Path,
    name: &str,
    bytes: &[u8],
    preserve_exec: bool,
) -> io::Result<()> {
    let _ = dst_contained.write_atomic_file(name, bytes)?;
    if preserve_exec || looks_like_shared_library(name) {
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

fn mirror_local_relative_symlink(
    src_link: &Path,
    dst_link: &Path,
    verified_paths: &BTreeSet<PathBuf>,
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
    if !fs::metadata(parent).is_ok_and(|m| is_trusted_neighbor_dir(parent, &m)) {
        return;
    }
    let resolved = parent.join(&target);
    let trusted = verified_paths.contains(&normalize_target_path(&resolved))
        || fs::symlink_metadata(&resolved).is_ok_and(|m| {
            m.is_file() && platform::fs::ensure_trusted_artifact(&resolved, &m).is_ok()
        });
    if trusted {
        let _ = platform::fs::symlink(&target, dst_link);
    }
}

fn is_build_only_ext(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("rlib" | "rmeta" | "d" | "pdb" | "o")
    )
}
