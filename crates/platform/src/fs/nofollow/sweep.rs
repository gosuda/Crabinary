//! No-follow directory listing and bounded recursive cleanup for [`ContainedDirectory`].

use std::ffi::OsStr;
use std::fs::{DirEntry, FileType, Metadata};
use std::io;
use std::path::Path;

use super::portable::{is_link_or_reparse, open_child_os_impl, verify_anchor_impl};
use super::{ChildMode, ContainedDirectory};

const MAX_SWEEP_DEPTH: usize = 64;

impl ContainedDirectory {
    /// Maximum nested subdirectory depth traversed by [`ContainedDirectory::remove_children_except`].
    pub const MAX_SWEEP_DEPTH: usize = MAX_SWEEP_DEPTH;

    /// Lists non-symlink direct child directory names relative to this open directory handle.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory anchor changed or reading the directory fails.
    pub fn child_directory_names(&self) -> io::Result<Vec<String>> {
        verify_anchor_impl(self)?;
        list_filtered_names(&self.access_path, true)
    }

    /// Lists non-symlink direct regular-file names (excluding `.tmp-*` staging files) inside this directory.
    ///
    /// # Errors
    ///
    /// Returns an error if the directory anchor changed or reading the directory fails.
    pub fn child_file_names(&self) -> io::Result<Vec<String>> {
        verify_anchor_impl(self)?;
        list_filtered_names(&self.access_path, false)
    }

    /// Removes all direct and nested entries inside this directory except optional top-level `keep`,
    /// never following symbolic links and refusing to cross user or filesystem-device boundaries.
    pub fn remove_children_except(&self, keep: Option<&str>) {
        remove_tree_bounded(self, keep, 0);
    }
}

fn list_filtered_names(access_path: &Path, want_dirs: bool) -> io::Result<Vec<String>> {
    Ok(std::fs::read_dir(access_path)?
        .filter_map(Result::ok)
        .filter_map(|entry| matching_entry_name(&entry, want_dirs))
        .collect())
}

fn entry_kind_matches(ft: FileType, want_dirs: bool) -> bool {
    if ft.is_symlink() {
        return false;
    }
    if want_dirs { ft.is_dir() } else { ft.is_file() }
}

fn matching_entry_name(entry: &DirEntry, want_dirs: bool) -> Option<String> {
    let ft = entry.file_type().ok()?;
    if !entry_kind_matches(ft, want_dirs) {
        return None;
    }
    let name = entry.file_name().into_string().ok()?;
    if !want_dirs && name.starts_with(".tmp-") {
        return None;
    }
    Some(name)
}

fn remove_tree_bounded(dir: &ContainedDirectory, keep: Option<&str>, depth: usize) {
    if depth > MAX_SWEEP_DEPTH || verify_anchor_impl(dir).is_err() {
        return;
    }
    let Ok(entries) = std::fs::read_dir(&dir.access_path) else {
        return;
    };
    for entry in entries.flatten() {
        remove_one_entry(dir, &entry.file_name(), keep, depth);
    }
}

fn remove_one_entry(dir: &ContainedDirectory, name: &OsStr, keep: Option<&str>, depth: usize) {
    if keep.is_some_and(|skip| name == OsStr::new(skip)) {
        return;
    }
    let child_path = dir.access_path.join(name);
    let Ok(meta) = std::fs::symlink_metadata(&child_path) else {
        return;
    };
    if !entry_owned_by_dir(dir, &meta) {
        return;
    }
    if is_link_or_reparse(&meta) || !meta.file_type().is_dir() {
        remove_non_dir_entry(&child_path);
        return;
    }
    if !subdir_same_device(dir, &meta) {
        return;
    }
    remove_contained_subdir(dir, name, &child_path, &meta, depth);
}

fn remove_non_dir_entry(child_path: &Path) {
    if std::fs::remove_file(child_path).is_err() {
        let _ = std::fs::remove_dir(child_path);
    }
}

#[cfg(unix)]
fn entry_owned_by_dir(dir: &ContainedDirectory, meta: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    meta.uid() == dir.uid
}

#[cfg(not(unix))]
fn entry_owned_by_dir(dir: &ContainedDirectory, meta: &Metadata) -> bool {
    let _ = (dir, meta);
    true
}

#[cfg(unix)]
fn subdir_same_device(dir: &ContainedDirectory, meta: &Metadata) -> bool {
    use std::os::unix::fs::MetadataExt as _;

    meta.dev() == dir.device
}

#[cfg(not(unix))]
fn subdir_same_device(dir: &ContainedDirectory, meta: &Metadata) -> bool {
    let _ = (dir, meta);
    true
}

fn remove_contained_subdir(
    dir: &ContainedDirectory,
    name: &OsStr,
    child_path: &Path,
    meta: &Metadata,
    depth: usize,
) {
    #[cfg(unix)]
    let expected_ino = {
        use std::os::unix::fs::MetadataExt as _;
        Some(meta.ino())
    };
    #[cfg(not(unix))]
    let expected_ino = {
        let _ = meta;
        None
    };
    let Ok(sub) = open_child_os_impl(dir, name, expected_ino, ChildMode::Preserve) else {
        return;
    };
    remove_tree_bounded(&sub, None, depth + 1);
    drop(sub);
    let _ = std::fs::remove_dir(child_path);
}
