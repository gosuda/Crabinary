//! No-follow directory listing and bounded recursive cleanup for [`ContainedDirectory`].

use std::io;
#[cfg(target_os = "linux")]
use std::{
    ffi::OsStr,
    fs::{DirEntry, Metadata},
    os::unix::fs::MetadataExt as _,
    path::Path,
};

use super::ContainedDirectory;

#[cfg(target_os = "linux")]
const MAX_SWEEP_DEPTH: usize = 16;

impl ContainedDirectory {
    /// Lists non-symlink direct child directory names relative to this open directory handle.
    ///
    /// # Errors
    ///
    /// Returns an error if reading the directory fails or the host is unsupported.
    pub fn child_directory_names(&self) -> io::Result<Vec<String>> {
        #[cfg(target_os = "linux")]
        return list_child_dirs_linux(&self.fd_path);
        #[cfg(not(target_os = "linux"))]
        {
            let _ = self;
            Err(super::unsupported())
        }
    }

    /// Removes all direct and nested entries inside this directory except optional top-level `keep`,
    /// never following symbolic links and refusing to cross user or filesystem-device boundaries.
    pub fn remove_children_except(&self, keep: Option<&str>) {
        #[cfg(target_os = "linux")]
        self.remove_tree_bounded(keep, 0);
        #[cfg(not(target_os = "linux"))]
        let _ = (self, keep);
    }

    #[cfg(target_os = "linux")]
    fn remove_tree_bounded(&self, keep: Option<&str>, depth: usize) {
        if depth > MAX_SWEEP_DEPTH {
            return;
        }
        let Ok(entries) = std::fs::read_dir(&self.fd_path) else {
            return;
        };
        for entry in entries.flatten() {
            self.remove_one_entry(&entry.file_name(), keep, depth);
        }
    }

    #[cfg(target_os = "linux")]
    fn remove_one_entry(&self, name: &OsStr, keep: Option<&str>, depth: usize) {
        if keep.is_some_and(|skip| name == OsStr::new(skip)) {
            return;
        }
        let child_path = self.fd_path.join(name);
        let Ok(meta) = std::fs::symlink_metadata(&child_path) else {
            return;
        };
        if meta.uid() != self.uid {
            return;
        }
        if meta.file_type().is_symlink() || !meta.file_type().is_dir() {
            let _ = std::fs::remove_file(&child_path);
            return;
        }
        if meta.dev() != self.device {
            return;
        }
        self.remove_contained_subdir(name, &child_path, &meta, depth);
    }

    #[cfg(target_os = "linux")]
    fn remove_contained_subdir(
        &self,
        name: &OsStr,
        child_path: &Path,
        meta: &Metadata,
        depth: usize,
    ) {
        let Ok(sub) = self.open_child_os(name, Some(meta.ino())) else {
            return;
        };
        sub.remove_tree_bounded(None, depth + 1);
        drop(sub);
        let _ = std::fs::remove_dir(child_path);
    }
}

#[cfg(target_os = "linux")]
fn list_child_dirs_linux(fd_path: &Path) -> io::Result<Vec<String>> {
    Ok(std::fs::read_dir(fd_path)?
        .filter_map(Result::ok)
        .filter_map(|entry| non_symlink_dir_name(&entry))
        .collect())
}

#[cfg(target_os = "linux")]
fn non_symlink_dir_name(entry: &DirEntry) -> Option<String> {
    let ft = entry.file_type().ok()?;
    if ft.is_symlink() || !ft.is_dir() {
        return None;
    }
    entry.file_name().into_string().ok()
}
