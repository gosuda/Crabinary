//! Profile-deduplicated verified executable staging preserving shared-library, helper, and nested resource layouts.

mod mirror;

use std::collections::BTreeMap;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

use platform::fs::ContainedDirectory;

use super::super::super::runner::normalize_lexical_path;
use super::super::super::verify::VerifiedArtifactFile;
use mirror::mirror_neighbor_tree;

struct StagedProfile {
    contained: ContainedDirectory,
    path: PathBuf,
    staged_files: BTreeMap<PathBuf, PathBuf>,
}

/// Deduplicates staged Cargo profile trees so sibling executables share one private `0700` layout ($O(N)$ storage).
pub(super) struct ProfileStageCache<'a> {
    stage_handle: &'a ContainedDirectory,
    stage_path: &'a Path,
    profiles: BTreeMap<PathBuf, StagedProfile>,
    fallback_slots: usize,
}

impl<'a> ProfileStageCache<'a> {
    pub(super) fn new(stage_handle: &'a ContainedDirectory, stage_path: &'a Path) -> Self {
        Self {
            stage_handle,
            stage_path,
            profiles: BTreeMap::new(),
            fallback_slots: 0,
        }
    }

    pub(super) fn resolve_or_stage_exec(
        &mut self,
        pid: u32,
        item: &VerifiedArtifactFile,
        all_files: &[VerifiedArtifactFile],
        staged_locks: &mut Vec<File>,
    ) -> io::Result<PathBuf> {
        if let Some(fd_path) = try_descriptor_exec_path(pid, item)? {
            return Ok(fd_path);
        }
        self.stage_verified_copy(item, all_files, staged_locks)
    }

    pub(super) fn stage_verified_copy(
        &mut self,
        item: &VerifiedArtifactFile,
        all_files: &[VerifiedArtifactFile],
        staged_locks: &mut Vec<File>,
    ) -> io::Result<PathBuf> {
        let exe_name = item
            .path
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("bin");
        let (layout_root, nested_subdir) = detect_profile_layout(&item.path);
        let Some(raw_root) = layout_root else {
            return self.stage_isolated_file(exe_name, item, staged_locks);
        };
        let norm_root = normalize_target_path(raw_root);
        let target_exe_abs = normalize_target_path(&item.path);
        self.ensure_profile_materialized(&norm_root, raw_root, all_files)?;
        let profile = self
            .profiles
            .get_mut(&norm_root)
            .ok_or_else(|| io::Error::other("missing staged profile"))?;
        let staged_exe = if let Some(existing) = profile.staged_files.get(&target_exe_abs) {
            existing.clone()
        } else {
            let created = write_into_profile(profile, nested_subdir, exe_name, &item.bytes)?;
            profile.staged_files.insert(target_exe_abs, created.clone());
            created
        };
        platform::fs::mark_executable(&staged_exe)?;
        staged_locks.push(platform::fs::open_library(&staged_exe)?);
        Ok(staged_exe)
    }

    fn ensure_profile_materialized(
        &mut self,
        norm_root: &Path,
        raw_root: &Path,
        all_files: &[VerifiedArtifactFile],
    ) -> io::Result<()> {
        if self.profiles.contains_key(norm_root) {
            return Ok(());
        }
        let slot_name = format!("profile-{}", self.profiles.len());
        let contained = self.stage_handle.ensure_child(&slot_name)?;
        let path = self.stage_path.join(&slot_name);
        let mut staged_files = BTreeMap::new();
        mirror_neighbor_tree(raw_root, &contained, &path, all_files, &mut staged_files, 0);
        self.profiles.insert(
            norm_root.to_path_buf(),
            StagedProfile {
                contained,
                path,
                staged_files,
            },
        );
        Ok(())
    }

    fn stage_isolated_file(
        &mut self,
        exe_name: &str,
        item: &VerifiedArtifactFile,
        staged_locks: &mut Vec<File>,
    ) -> io::Result<PathBuf> {
        let slot_name = format!("solo-{}", self.fallback_slots);
        self.fallback_slots += 1;
        let slot_contained = self.stage_handle.ensure_child(&slot_name)?;
        let _ = slot_contained.write_atomic_file(exe_name, &item.bytes)?;
        let staged_exe = self.stage_path.join(slot_name).join(exe_name);
        platform::fs::mark_executable(&staged_exe)?;
        staged_locks.push(platform::fs::open_library(&staged_exe)?);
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

fn write_into_profile(
    profile: &StagedProfile,
    nested_subdir: Option<&str>,
    exe_name: &str,
    bytes: &[u8],
) -> io::Result<PathBuf> {
    if let Some(sub) = nested_subdir {
        let sub_dir = profile.contained.ensure_child(sub)?;
        let _ = sub_dir.write_atomic_file(exe_name, bytes)?;
        Ok(profile.path.join(sub).join(exe_name))
    } else {
        let _ = profile.contained.write_atomic_file(exe_name, bytes)?;
        Ok(profile.path.join(exe_name))
    }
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

pub(super) fn normalize_target_path(path: &Path) -> PathBuf {
    let base = platform::process::working_directory()
        .map_or_else(|_| path.to_path_buf(), |cwd| cwd.join(path));
    normalize_lexical_path(&base)
}
