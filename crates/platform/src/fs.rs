//! Host filesystem primitives.

use std::io;
use std::path::Path;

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
    use super::symlink;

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
}
