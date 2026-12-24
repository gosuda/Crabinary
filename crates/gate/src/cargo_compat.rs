//! The test executable environment of the pinned Cargo layout.

use std::collections::BTreeSet;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

use crate::failure::Failure;

/// A `linked_paths` entry without its Cargo kind prefix.
pub(crate) fn linked_path(path: &str) -> PathBuf {
    match path.split_once('=') {
        Some(("native" | "crate" | "dependency" | "framework" | "all", rest)) => rest.into(),
        _ => path.into(),
    }
}

/// The final artifact root below which Cargo filters native library paths.
pub(crate) fn artifact_root(executable: &Path) -> Result<PathBuf, Failure> {
    let parent = executable
        .parent()
        .ok_or_else(|| Failure::tool("test executable has no directory"))?;
    if parent.file_name() == Some(OsStr::new("out")) {
        let root = parent
            .parent()
            .and_then(Path::parent)
            .and_then(Path::parent)
            .filter(|build| build.file_name() == Some(OsStr::new("build")))
            .and_then(Path::parent);
        if let Some(root) = root {
            return Ok(root.to_path_buf());
        }
    }
    if matches!(
        parent.file_name(),
        Some(name) if name == "deps" || name == "examples"
    ) {
        return parent
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| Failure::tool("test executable has no artifact root"));
    }
    Ok(parent.to_path_buf())
}

/// The dynamic-library search path that pinned Cargo gives a test executable.
pub(crate) fn search_paths(
    native: impl IntoIterator<Item = PathBuf>,
    artifact_root: &Path,
    dependency_outputs: &BTreeSet<PathBuf>,
    sysroot_target_libdir: &Path,
    inherited: Option<&OsStr>,
    fallback_dirs: impl IntoIterator<Item = PathBuf>,
) -> Vec<PathBuf> {
    let native: BTreeSet<PathBuf> = native.into_iter().collect();
    let mut paths: Vec<PathBuf> = native
        .into_iter()
        .map(|path| match path.to_str() {
            Some(text) => linked_path(text),
            None => path,
        })
        .filter(|path| path.starts_with(artifact_root))
        .collect();
    paths.push(artifact_root.to_path_buf());
    paths.extend(dependency_outputs.iter().cloned());
    paths.push(sysroot_target_libdir.to_path_buf());
    let inherited: Vec<PathBuf> = inherited
        .map(std::env::split_paths)
        .into_iter()
        .flatten()
        .collect();
    let inherited_empty = inherited.is_empty();
    if inherited.starts_with(&paths) {
        inherited
    } else {
        paths.extend(inherited);
        if inherited_empty {
            paths.extend(fallback_dirs);
        }
        paths
    }
}

pub(crate) fn join_paths(paths: &[PathBuf]) -> Result<OsString, Failure> {
    std::env::join_paths(paths).map_err(|error| Failure::tool(format!("library path: {error}")))
}

/// Output directories of Rust `dylib` units, reconstructing the unit output
/// directory when Cargo reports only the uplifted artifact in the root.
pub(crate) fn dependency_outputs(
    artifact_root: &Path,
    dylib_files: &BTreeSet<PathBuf>,
) -> Result<BTreeSet<PathBuf>, Failure> {
    let mut outputs = BTreeSet::new();
    for file in dylib_files {
        let Some(parent) = file.parent() else {
            continue;
        };
        if parent != artifact_root {
            outputs.insert(parent.to_path_buf());
            continue;
        }
        if let Some(out) = unit_output_of_uplifted(artifact_root, file)? {
            outputs.insert(out);
        }
    }
    Ok(outputs)
}

fn unit_output_of_uplifted(artifact_root: &Path, file: &Path) -> Result<Option<PathBuf>, Failure> {
    let Some(name) = file.file_name() else {
        return Ok(None);
    };
    let Ok(metadata) = std::fs::metadata(file) else {
        return Ok(None);
    };
    let wanted =
        platform::artifact::file_identity(&metadata).map_err(|error| Failure::at(file, error))?;
    let build = artifact_root.join("build");
    let Ok(packages) = std::fs::read_dir(build) else {
        return Ok(None);
    };
    for package in packages.flatten() {
        if let Some(out) = unit_output_in_package(&package.path(), name, wanted)? {
            return Ok(Some(out));
        }
    }
    Ok(None)
}

fn unit_output_in_package(
    package: &Path,
    name: &OsStr,
    wanted: platform::artifact::FileIdentity,
) -> Result<Option<PathBuf>, Failure> {
    let Ok(units) = std::fs::read_dir(package) else {
        return Ok(None);
    };
    for unit in units.flatten() {
        let out = unit.path().join("out");
        let candidate = out.join(name);
        let Ok(metadata) = std::fs::metadata(&candidate) else {
            continue;
        };
        let identity = platform::artifact::file_identity(&metadata)
            .map_err(|error| Failure::at(&candidate, error))?;
        if identity == wanted {
            return Ok(Some(out));
        }
    }
    Ok(None)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_paths_follow_sysroot_and_a_matching_prefix_is_not_duplicated() {
        check_inherited_search_path();
    }

    fn check_inherited_search_path() {
        let root = PathBuf::from("/target/debug");
        let native = PathBuf::from("/target/debug/build/pkg/hash/out");
        let dependency = PathBuf::from("/target/debug/build/dep/hash/out");
        let sysroot = PathBuf::from("/pin/lib/rustlib/x86_64-unknown-linux-gnu/lib");
        let dependencies = BTreeSet::from([dependency.clone()]);
        let generated = vec![native, root.clone(), dependency, sysroot];

        let mut inherited = generated.clone();
        inherited.push("/inherited".into());
        assert_eq!(
            search_paths(
                [generated[0].clone()],
                &root,
                &dependencies,
                &generated[3],
                Some(OsStr::new("/inherited")),
                []
            ),
            [generated.clone(), vec!["/inherited".into()]].concat()
        );
        let inherited_text = std::env::join_paths(&inherited).unwrap();
        assert_eq!(
            search_paths(
                [generated[0].clone()],
                &root,
                &dependencies,
                &generated[3],
                Some(&inherited_text),
                []
            ),
            inherited
        );
    }

    #[test]
    fn fallback_dirs_apply_only_to_an_empty_inherited_library_path() {
        check_fallback_dirs_apply_only_to_an_empty_inherited_library_path();
    }

    fn check_fallback_dirs_apply_only_to_an_empty_inherited_library_path() {
        let root = PathBuf::from("/target/debug");
        let native = PathBuf::from("/target/debug/build/pkg/hash/out");
        let sysroot = PathBuf::from("/pin/lib/rustlib/x86_64-unknown-linux-gnu/lib");
        let generated = vec![native.clone(), root.clone(), sysroot.clone()];
        let fallback = PathBuf::from("/fallback");

        assert_eq!(
            search_paths(
                [native.clone()],
                &root,
                &BTreeSet::new(),
                &sysroot,
                None,
                [fallback.clone()]
            ),
            [generated.clone(), vec![fallback.clone()]].concat()
        );
        assert_eq!(
            search_paths(
                [native],
                &root,
                &BTreeSet::new(),
                &sysroot,
                Some(OsStr::new("/inherited")),
                [fallback]
            ),
            [generated, vec!["/inherited".into()]].concat()
        );
    }

    #[test]
    fn an_uplifted_dylib_recovers_its_unit_output_directory() {
        check_uplifted_dylib_output();
    }

    fn check_uplifted_dylib_output() {
        let scratch = crate::fixture::Scratch::new();
        let root = scratch.path().join("target/debug");
        let out = root.join("build/dep/0123456789abcdef/out");
        std::fs::create_dir_all(&out).unwrap();
        let unit = out.join("libdep.so");
        std::fs::write(&unit, b"lib").unwrap();
        std::fs::create_dir_all(&root).unwrap();
        let uplifted = root.join("libdep.so");
        std::fs::hard_link(&unit, &uplifted).unwrap();

        let files = BTreeSet::from([uplifted]);
        assert_eq!(
            dependency_outputs(&root, &files).unwrap(),
            BTreeSet::from([out])
        );
    }
}
