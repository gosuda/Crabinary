//! Host artifact names, executable discovery and target-library layout.

use std::io;
use std::path::{Path, PathBuf};

mod cargo_home;
mod search_path;
mod storage;

pub use cargo_home::cargo_home;
pub use search_path::{
    dynamic_library_search_path, executable_search_path_with_first, search_path_entries,
};
pub use storage::{FileStorage, file_storage};

/// The host tool used to inspect object symbols.
#[cfg(target_os = "macos")]
pub const OBJECT_INSPECTOR: &str = "nm";
/// The host tool used to inspect object symbols.
#[cfg(not(target_os = "macos"))]
pub const OBJECT_INSPECTOR: &str = "readelf";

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

/// The environment variable Cargo uses for dynamic-library search paths on this host.
#[cfg(all(unix, not(target_os = "macos")))]
pub const DYNAMIC_LIBRARY_PATH_VARIABLE: &str = "LD_LIBRARY_PATH";
/// The environment variable Cargo uses for dynamic-library search paths on this host.
///
/// The fallback variable does not override a library's install path and avoids
/// the system dynamic-library lookup cost of `DYLD_LIBRARY_PATH`.
#[cfg(target_os = "macos")]
pub const DYNAMIC_LIBRARY_PATH_VARIABLE: &str = "DYLD_FALLBACK_LIBRARY_PATH";
/// The environment variable Cargo uses for dynamic-library search paths on this host.
#[cfg(windows)]
pub const DYNAMIC_LIBRARY_PATH_VARIABLE: &str = "PATH";

/// The loader default directories preserved when Cargo sets an empty macOS fallback path.
#[must_use]
pub fn dynamic_library_fallback_dirs() -> Vec<PathBuf> {
    let home = std::env::var_os("HOME");
    dynamic_library_fallback_dirs_in(home.as_deref().map(Path::new))
}

fn dynamic_library_fallback_dirs_in(home: Option<&Path>) -> Vec<PathBuf> {
    #[cfg(target_os = "macos")]
    {
        let mut dirs = Vec::new();
        if let Some(home) = home {
            dirs.push(home.join("lib"));
        }
        dirs.push(PathBuf::from("/usr/local/lib"));
        dirs.push(PathBuf::from("/usr/lib"));
        dirs
    }
    #[cfg(not(target_os = "macos"))]
    {
        let _ = home;
        Vec::new()
    }
}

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

/// The executable path of `tool` inside the `bin` directory of one toolchain root.
#[must_use]
pub fn toolchain_executable(root: &Path, tool: &str) -> PathBuf {
    root.join("bin").join(executable_name(tool))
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

/// The host storage identity of one artifact.
///
/// Values compare metadata snapshots of live files on one host. The host may
/// reuse one value after unlinking.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub struct FileIdentity {
    device: u64,
    node: u64,
}

impl FileIdentity {
    /// Constructs a host storage identity from raw device and node values.
    #[must_use]
    pub const fn from_parts(device: u64, node: u64) -> Self {
        Self { device, node }
    }

    /// The decimal storage device identifier (`st_dev` on Unix).
    #[must_use]
    pub const fn device(self) -> u64 {
        self.device
    }

    /// The decimal file serial number (`st_ino` on Unix).
    #[must_use]
    pub const fn node(self) -> u64 {
        self.node
    }
}

#[cfg(unix)]
/// The storage identity described by `metadata`.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no stable file-identity implementation.
pub fn file_identity(metadata: &std::fs::Metadata) -> io::Result<FileIdentity> {
    use std::os::unix::fs::MetadataExt as _;

    Ok(FileIdentity {
        device: metadata.dev(),
        node: metadata.ino(),
    })
}

#[cfg(not(unix))]
/// The storage identity described by `metadata`.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no stable file-identity implementation.
pub fn file_identity(metadata: &std::fs::Metadata) -> io::Result<FileIdentity> {
    let _ = metadata;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported host operation",
    ))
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
    #[cfg(unix)]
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
    fn dynamic_library_path_variable_matches_cargo_host_rules() {
        check_dynamic_library_path_variable_matches_cargo_host_rules();
    }

    fn check_dynamic_library_path_variable_matches_cargo_host_rules() {
        #[cfg(target_os = "linux")]
        assert_eq!(DYNAMIC_LIBRARY_PATH_VARIABLE, "LD_LIBRARY_PATH");
        #[cfg(target_os = "macos")]
        assert_eq!(DYNAMIC_LIBRARY_PATH_VARIABLE, "DYLD_FALLBACK_LIBRARY_PATH");
        #[cfg(windows)]
        assert_eq!(DYNAMIC_LIBRARY_PATH_VARIABLE, "PATH");
    }

    #[test]
    fn dynamic_library_fallback_dirs_match_the_host_loader_rules() {
        check_dynamic_library_fallback_dirs_match_the_host_loader_rules();
    }

    fn check_dynamic_library_fallback_dirs_match_the_host_loader_rules() {
        #[cfg(target_os = "macos")]
        assert_eq!(
            dynamic_library_fallback_dirs_in(Some(Path::new("/home/user"))),
            [
                PathBuf::from("/home/user/lib"),
                PathBuf::from("/usr/local/lib"),
                PathBuf::from("/usr/lib")
            ]
        );
        #[cfg(not(target_os = "macos"))]
        assert_eq!(
            dynamic_library_fallback_dirs_in(Some(Path::new("/home/user"))),
            Vec::<PathBuf>::new()
        );
    }

    #[test]
    fn toolchain_executables_use_host_executable_names() {
        check_toolchain_executables_use_host_executable_names();
    }

    fn check_toolchain_executables_use_host_executable_names() {
        #[cfg(not(windows))]
        assert_eq!(
            toolchain_executable(Path::new("/pin"), "cargo"),
            Path::new("/pin/bin/cargo")
        );
        #[cfg(windows)]
        assert_eq!(
            toolchain_executable(Path::new("/pin"), "cargo"),
            Path::new("/pin/bin/cargo.exe")
        );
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

    #[cfg(unix)]
    #[test]
    fn hard_linked_artifacts_share_identity_and_copies_do_not() {
        check_hard_linked_artifacts_share_identity_and_copies_do_not();
    }

    #[cfg(unix)]
    fn check_hard_linked_artifacts_share_identity_and_copies_do_not() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "platform-identity-test-{}-{nanos}",
            std::process::id()
        ));
        let original = root.join("original.so");
        let linked = root.join("linked.so");
        let copied = root.join("copied.so");
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(&original, b"same").unwrap();
        std::fs::hard_link(&original, &linked).unwrap();
        std::fs::write(&copied, b"same").unwrap();

        let identity = |path: &Path| file_identity(&path.metadata().unwrap()).unwrap();
        let original_identity = identity(&original);
        let linked_identity = identity(&linked);
        let copied_identity = identity(&copied);

        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(original_identity, linked_identity);
        assert_ne!(original_identity, copied_identity);
    }
}
