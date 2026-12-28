//! Pinned Cargo 1.101.0 target-profile directory layout and intermediate-artifact classification.

use std::path::{Path, PathBuf};

/// Splits a pinned Cargo 1.101.0 executable path into `(profile_root, nested_executable_subdir)`
/// when the executable resides inside a profile directory or one of Cargo's profile executable
/// subdirectories (`deps` or `examples`).
#[must_use]
pub(crate) fn classify_profile_executable_layout(exe_path: &Path) -> (Option<&Path>, Option<&str>) {
    let Some(parent) = exe_path.parent().filter(|p| !p.as_os_str().is_empty()) else {
        return (None, None);
    };
    if let Some(dir_name) = parent.file_name().and_then(|n| n.to_str())
        && is_profile_runtime_subdir_name(dir_name)
        && let Some(grandparent) = parent.parent().filter(|p| !p.as_os_str().is_empty())
    {
        return (Some(grandparent), Some(dir_name));
    }
    (Some(parent), None)
}

/// Remaps a library search path `relative_subpath` beneath a pinned Cargo 1.101.0 profile root
/// onto `staged_root` when it designates the profile root itself or a mirrored Cargo runtime
/// subdirectory (`deps` or `examples`).
#[must_use]
pub(crate) fn remap_profile_library_subpath(
    relative_subpath: &Path,
    staged_root: &Path,
) -> Option<PathBuf> {
    if relative_subpath.as_os_str().is_empty() {
        return Some(staged_root.to_path_buf());
    }
    let dir_name = relative_subpath.to_str()?;
    is_profile_runtime_subdir_name(dir_name).then(|| staged_root.join(relative_subpath))
}

/// Reports whether `dir_name` is a top-level pinned Cargo 1.101.0 build-cache directory inside a
/// profile root that does not hold runtime neighbor assets.
#[must_use]
pub(crate) fn is_profile_build_cache_dir(dir_name: &str) -> bool {
    matches!(dir_name, "incremental" | ".fingerprint" | "build")
}

/// Reports whether `path` carries a pinned Cargo/rustc intermediate compile-only extension that
/// should be skipped when staging runtime neighbor files.
#[must_use]
pub(crate) fn is_compiler_intermediate_artifact(path: &Path) -> bool {
    matches!(
        path.extension().and_then(|ext| ext.to_str()),
        Some("rlib" | "rmeta" | "d" | "pdb" | "o")
    )
}

fn is_profile_runtime_subdir_name(dir_name: &str) -> bool {
    matches!(dir_name, "deps" | "examples")
}

#[cfg(test)]
mod tests {
    use std::path::{Path, PathBuf};

    use super::{
        classify_profile_executable_layout, is_compiler_intermediate_artifact,
        is_profile_build_cache_dir, remap_profile_library_subpath,
    };

    fn check_profile_layout_and_library_subpath_classification() {
        assert_eq!(
            classify_profile_executable_layout(Path::new("/ws/target/debug/deps/t-1")),
            (Some(Path::new("/ws/target/debug")), Some("deps"))
        );
        assert_eq!(
            classify_profile_executable_layout(Path::new("/ws/target/debug/examples/demo")),
            (Some(Path::new("/ws/target/debug")), Some("examples"))
        );
        assert_eq!(
            classify_profile_executable_layout(Path::new("/ws/target/debug/app")),
            (Some(Path::new("/ws/target/debug")), None)
        );
        let staged = Path::new("/stg/profile-0");
        assert_eq!(
            remap_profile_library_subpath(Path::new(""), staged),
            Some(PathBuf::from("/stg/profile-0"))
        );
        assert_eq!(
            remap_profile_library_subpath(Path::new("deps"), staged),
            Some(PathBuf::from("/stg/profile-0/deps"))
        );
        assert_eq!(
            remap_profile_library_subpath(Path::new("examples"), staged),
            Some(PathBuf::from("/stg/profile-0/examples"))
        );
        assert_eq!(
            remap_profile_library_subpath(Path::new("build/pkg-1/out"), staged),
            None
        );
        assert!(is_profile_build_cache_dir("incremental"));
        assert!(is_profile_build_cache_dir(".fingerprint"));
        assert!(is_profile_build_cache_dir("build"));
        assert!(!is_profile_build_cache_dir("assets"));
        assert!(is_compiler_intermediate_artifact(Path::new("libfoo.rlib")));
        assert!(!is_compiler_intermediate_artifact(Path::new("libfoo.so")));
    }

    #[test]
    fn profile_layout_and_library_subpath_classification_matches_cargo_1_101() {
        check_profile_layout_and_library_subpath_classification();
    }
}
