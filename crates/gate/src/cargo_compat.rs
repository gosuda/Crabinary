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
    if inherited.starts_with(&paths) {
        inherited
    } else {
        paths.extend(inherited);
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
) -> BTreeSet<PathBuf> {
    let mut outputs = BTreeSet::new();
    for file in dylib_files {
        let Some(parent) = file.parent() else {
            continue;
        };
        if parent != artifact_root {
            outputs.insert(parent.to_path_buf());
            continue;
        }
        outputs.extend(unit_output_of_uplifted(artifact_root, file));
    }
    outputs
}

fn unit_output_of_uplifted(artifact_root: &Path, file: &Path) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;

    let name = file.file_name()?;
    let metadata = std::fs::metadata(file).ok()?;
    let wanted = (metadata.dev(), metadata.ino());
    let build = artifact_root.join("build");
    std::fs::read_dir(build)
        .ok()?
        .flatten()
        .find_map(|package| unit_output_in_package(&package.path(), name, wanted))
}

fn unit_output_in_package(package: &Path, name: &OsStr, wanted: (u64, u64)) -> Option<PathBuf> {
    use std::os::unix::fs::MetadataExt;

    for unit in std::fs::read_dir(package).ok()?.flatten() {
        let out = unit.path().join("out");
        let metadata = std::fs::metadata(out.join(name)).ok();
        if metadata.is_some_and(|metadata| (metadata.dev(), metadata.ino()) == wanted) {
            return Some(out);
        }
    }
    None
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
                Some(OsStr::new("/inherited"))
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
                Some(&inherited_text)
            ),
            inherited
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
        assert_eq!(dependency_outputs(&root, &files), BTreeSet::from([out]));
    }
}
