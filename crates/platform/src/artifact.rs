//! Host artifact names, executable discovery and target-library layout.

use std::path::{Path, PathBuf};

/// The prefix of a dynamic library file stem on this host.
#[cfg(unix)]
pub const DYNAMIC_LIBRARY_PREFIX: &str = "lib";
/// The prefix of a dynamic library file stem on this host.
#[cfg(windows)]
pub const DYNAMIC_LIBRARY_PREFIX: &str = "";

/// The extension, including its dot, of a dynamic library on this host.
#[cfg(target_os = "linux")]
pub const DYNAMIC_LIBRARY_EXTENSION: &str = ".so";
/// The extension, including its dot, of a dynamic library on this host.
#[cfg(target_os = "macos")]
pub const DYNAMIC_LIBRARY_EXTENSION: &str = ".dylib";
/// The extension, including its dot, of a dynamic library on this host.
#[cfg(target_os = "windows")]
pub const DYNAMIC_LIBRARY_EXTENSION: &str = ".dll";

/// The file-name prefix of the pinned compiler driver library.
#[must_use]
pub fn pinned_driver_prefix() -> String {
    format!("{DYNAMIC_LIBRARY_PREFIX}rustc_driver-")
}

/// The executable file name of `stem` on this host.
#[must_use]
pub fn executable_name(stem: &str) -> String {
    #[cfg(windows)]
    {
        format!("{stem}.exe")
    }
    #[cfg(not(windows))]
    {
        stem.to_owned()
    }
}

/// Whether metadata names an executable regular file on this host.
#[must_use]
pub fn is_executable(metadata: &std::fs::Metadata) -> bool {
    if !metadata.is_file() {
        return false;
    }
    executable_permission(metadata)
}

#[cfg(unix)]
fn executable_permission(metadata: &std::fs::Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    metadata.permissions().mode() & 0o111 != 0
}

#[cfg(windows)]
fn executable_permission(_metadata: &std::fs::Metadata) -> bool {
    true
}

/// The first executable called `tool` in one operating-system search path.
#[must_use]
pub fn executable_in_path(tool: &str, search_path: &std::ffi::OsStr) -> Option<PathBuf> {
    std::env::split_paths(search_path)
        .flat_map(|directory| candidates(&directory, tool))
        .find(|candidate| {
            candidate
                .metadata()
                .is_ok_and(|metadata| is_executable(&metadata))
        })
}

fn candidates(directory: &Path, tool: &str) -> Vec<PathBuf> {
    #[cfg(windows)]
    {
        let path = directory.join(tool);
        if path.extension().is_some() {
            vec![path]
        } else {
            vec![path.with_extension("exe"), path]
        }
    }
    #[cfg(not(windows))]
    {
        vec![directory.join(tool)]
    }
}

/// The first executable called `tool` on `PATH`.
#[must_use]
pub fn executable_on_path(tool: &str) -> Option<PathBuf> {
    executable_in_path(tool, &std::env::var_os("PATH")?)
}

/// The directory of one compilation target inside one pin.
#[must_use]
pub fn target_dir(pin: &Path, compilation_target: &str) -> PathBuf {
    pin.join("lib").join("rustlib").join(compilation_target)
}

/// The target standard-library directory inside one pin.
#[must_use]
pub fn target_library_dir(pin: &Path, compilation_target: &str) -> PathBuf {
    target_dir(pin, compilation_target).join("lib")
}

#[cfg(test)]
mod tests {
    use std::io::Write as _;
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;

    use super::*;

    #[test]
    fn dynamic_library_names_follow_the_host_format() {
        check_dynamic_library_names_follow_the_host_format();
    }

    fn check_dynamic_library_names_follow_the_host_format() {
        #[cfg(target_os = "linux")]
        assert_eq!(DYNAMIC_LIBRARY_EXTENSION, ".so");
        #[cfg(target_os = "macos")]
        assert_eq!(DYNAMIC_LIBRARY_EXTENSION, ".dylib");
        #[cfg(target_os = "windows")]
        assert_eq!(DYNAMIC_LIBRARY_EXTENSION, ".dll");
    }

    #[test]
    fn target_library_layout_takes_the_compilation_target() {
        check_target_library_layout_takes_the_compilation_target();
    }

    fn check_target_library_layout_takes_the_compilation_target() {
        let found = target_library_dir(Path::new("/pin"), "aarch64-unknown-linux-gnu");
        assert_eq!(
            found,
            Path::new("/pin/lib/rustlib/aarch64-unknown-linux-gnu/lib")
        );
    }

    #[cfg(unix)]
    #[test]
    fn executable_discovery_requires_an_executable_file() {
        check_executable_discovery_requires_an_executable_file();
    }

    #[cfg(unix)]
    fn check_executable_discovery_requires_an_executable_file() {
        let root =
            std::env::temp_dir().join(format!("crabinary-platform-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&root);
        std::fs::create_dir_all(&root).unwrap();
        let executable = root.join("tool");
        let mut file = std::fs::File::create(&executable).unwrap();
        file.write_all(b"#!/bin/sh\n").unwrap();
        drop(file);
        assert!(executable_in_path("tool", root.as_os_str()).is_none());
        let mut permissions = executable.metadata().unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(&executable, permissions).unwrap();
        assert_eq!(
            executable_in_path("tool", root.as_os_str()),
            Some(executable)
        );
        let _ = std::fs::remove_dir_all(&root);
    }
}
