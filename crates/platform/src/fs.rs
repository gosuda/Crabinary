//! Host filesystem primitives.

use std::io;
use std::path::Path;

/// Marks `path` executable on this host.
///
/// Unix hosts add execute permission without changing read or write permission.
/// Hosts without executable mode bits verify that `path` exists and otherwise
/// do nothing.
///
/// # Errors
///
/// Returns the host error when `path` or its permissions cannot be inspected or
/// changed.
#[cfg(unix)]
pub fn mark_executable(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let mut permissions = std::fs::metadata(path)?.permissions();
    permissions.set_mode(permissions.mode() | 0o111);
    std::fs::set_permissions(path, permissions)
}

/// Marks `path` executable on this host.
///
/// Unix hosts add execute permission without changing read or write permission.
/// Hosts without executable mode bits verify that `path` exists and otherwise
/// do nothing.
///
/// # Errors
///
/// Returns the host error when `path` cannot be inspected.
#[cfg(not(unix))]
pub fn mark_executable(path: &Path) -> io::Result<()> {
    std::fs::metadata(path).map(|_| ())
}

/// Restricts the directory `path` to its owner on this host.
///
/// # Errors
///
/// Returns `InvalidInput` when `path` is not a directory, `Unsupported` on a
/// host with no owner-only directory implementation, or the host error when
/// permissions cannot be inspected or changed.
#[cfg(unix)]
pub fn make_directory_private(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::PermissionsExt as _;

    let metadata = std::fs::metadata(path)?;
    if !metadata.is_dir() {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "not a directory",
        ));
    }
    let mut permissions = metadata.permissions();
    permissions.set_mode(0o700);
    std::fs::set_permissions(path, permissions)
}

/// Restricts the directory `path` to its owner on this host.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no owner-only directory implementation.
#[cfg(not(unix))]
pub fn make_directory_private(path: &Path) -> io::Result<()> {
    let _ = path;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported host operation",
    ))
}

#[cfg(unix)]
/// Creates the symbolic link `link` referring to `original`.
///
/// The link preserves the caller's target form: a relative `original` stays
/// relative to the directory containing `link`.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no symbolic-link implementation.
pub fn symlink(original: &Path, link: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(original, link)
}

#[cfg(not(unix))]
/// Creates the symbolic link `link` referring to `original`.
///
/// The link preserves the caller's target form: a relative `original` stays
/// relative to the directory containing `link`.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no symbolic-link implementation.
pub fn symlink(original: &Path, link: &Path) -> io::Result<()> {
    let _ = (original, link);
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported host operation",
    ))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::path::PathBuf;

    #[cfg(unix)]
    use super::{make_directory_private, mark_executable, symlink};

    #[cfg(unix)]
    #[test]
    fn symbolic_links_refer_to_file_and_directory_targets() {
        check_symbolic_links_refer_to_file_and_directory_targets();
    }

    #[cfg(unix)]
    fn check_symbolic_links_refer_to_file_and_directory_targets() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "platform-symlink-test-{}-{nanos}",
            std::process::id()
        ));
        let file = root.join("target-file");
        let directory = root.join("target-directory");
        let nested = directory.join("nested");
        let file_link = root.join("file-link");
        let directory_link = root.join("directory-link");
        std::fs::create_dir_all(&directory).unwrap();
        std::fs::write(&file, b"before").unwrap();
        std::fs::write(&nested, b"nested").unwrap();

        symlink(&file, &file_link).unwrap();
        symlink(&directory, &directory_link).unwrap();
        std::fs::write(&file, b"after").unwrap();

        let file_bytes = std::fs::read(&file_link).unwrap();
        let nested_bytes = std::fs::read(directory_link.join("nested")).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(file_bytes, b"after");
        assert_eq!(nested_bytes, b"nested");
    }

    #[cfg(unix)]
    #[test]
    fn a_relative_symbolic_link_target_stays_relative() {
        check_a_relative_symbolic_link_target_stays_relative();
    }

    #[cfg(unix)]
    fn check_a_relative_symbolic_link_target_stays_relative() {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "platform-relative-link-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::write(root.join("target"), b"target").unwrap();
        let link = root.join("link");

        symlink(std::path::Path::new("target"), &link).unwrap();

        let target = std::fs::read_link(&link).unwrap();
        let bytes = std::fs::read(&link).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(target, PathBuf::from("target"));
        assert_eq!(bytes, b"target");
    }

    #[cfg(unix)]
    #[test]
    fn marking_an_executable_preserves_read_and_write_permissions() {
        check_marking_an_executable_preserves_read_and_write_permissions();
    }

    #[cfg(unix)]
    fn check_marking_an_executable_preserves_read_and_write_permissions() {
        use std::os::unix::fs::PermissionsExt as _;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "platform-executable-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        let script = root.join("script");
        std::fs::write(
            &script,
            "#!/bin/sh
exit 0
",
        )
        .unwrap();
        std::fs::set_permissions(&script, std::fs::Permissions::from_mode(0o600)).unwrap();

        mark_executable(&script).unwrap();

        let mode = script.metadata().unwrap().permissions().mode();
        let output = std::process::Command::new(&script).status().unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(mode & 0o111, 0o111);
        assert_eq!(mode & 0o666, 0o600);
        assert!(output.success());
    }

    #[cfg(unix)]
    #[test]
    fn a_private_directory_removes_group_and_other_access() {
        check_a_private_directory_removes_group_and_other_access();
    }

    #[cfg(unix)]
    fn check_a_private_directory_removes_group_and_other_access() {
        use std::os::unix::fs::PermissionsExt as _;

        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "platform-private-directory-test-{}-{nanos}",
            std::process::id()
        ));
        std::fs::create_dir_all(&root).unwrap();
        std::fs::set_permissions(&root, std::fs::Permissions::from_mode(0o755)).unwrap();
        std::fs::write(root.join("inside"), b"inside").unwrap();

        make_directory_private(&root).unwrap();

        let mode = root.metadata().unwrap().permissions().mode();
        let bytes = std::fs::read(root.join("inside")).unwrap();
        let file_error = make_directory_private(&root.join("inside")).unwrap_err();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(mode & 0o700, 0o700);
        assert_eq!(mode & 0o077, 0);
        assert_eq!(bytes, b"inside");
        assert_eq!(file_error.kind(), std::io::ErrorKind::InvalidInput);
    }
}
