//! Host storage accounting metadata for regular files.

use std::fs::Metadata;
use std::io;

use super::FileIdentity;

#[cfg(unix)]
const POSIX_BLOCK_BYTES: u64 = 512;

/// Storage identity, directory link count, and allocated space of one file snapshot.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct FileStorage {
    identity: FileIdentity,
    links: u64,
    allocated_bytes: u64,
}

impl FileStorage {
    /// The host storage identity (`(st_dev, st_ino)` on Unix).
    #[must_use]
    pub const fn identity(self) -> FileIdentity {
        self.identity
    }

    /// The directory link count reported by the filesystem (`st_nlink` on Unix).
    #[must_use]
    pub const fn links(self) -> u64 {
        self.links
    }

    /// Allocated storage bytes (`st_blocks * 512` on Unix).
    #[must_use]
    pub const fn allocated_bytes(self) -> u64 {
        self.allocated_bytes
    }
}

#[cfg(unix)]
/// Reads storage identity, link count, and allocated bytes from `metadata`.
///
/// # Errors
///
/// Returns `Unsupported` on hosts without stable inode, link-count, and block
/// metadata.
pub fn file_storage(metadata: &Metadata) -> io::Result<FileStorage> {
    use std::os::unix::fs::MetadataExt as _;

    Ok(FileStorage {
        identity: super::file_identity(metadata)?,
        links: metadata.nlink(),
        allocated_bytes: metadata.blocks().saturating_mul(POSIX_BLOCK_BYTES),
    })
}

#[cfg(not(unix))]
/// Reads storage identity, link count, and allocated bytes from `metadata`.
///
/// # Errors
///
/// Returns `Unsupported` on hosts without stable inode, link-count, and block
/// metadata.
pub fn file_storage(metadata: &Metadata) -> io::Result<FileStorage> {
    let _ = metadata;
    Err(io::Error::new(
        io::ErrorKind::Unsupported,
        "unsupported host operation",
    ))
}

#[cfg(all(test, unix))]
mod tests {
    use super::*;

    #[test]
    fn hard_link_reports_shared_identity_and_link_count() -> io::Result<()> {
        check_hard_link_reports_shared_identity_and_link_count()
    }

    fn fixture_root() -> io::Result<std::path::PathBuf> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map_err(io::Error::other)?
            .as_nanos();
        Ok(std::env::temp_dir().join(format!(
            "platform-storage-test-{}-{nanos}",
            std::process::id()
        )))
    }

    fn write_fixture(root: &std::path::Path) -> io::Result<()> {
        let original = root.join("a");
        std::fs::create_dir_all(root)?;
        std::fs::write(&original, b"bytes")?;
        std::fs::hard_link(&original, root.join("b"))?;
        std::fs::write(root.join("c"), b"bytes")
    }

    fn read_fixture(root: &std::path::Path) -> io::Result<(FileStorage, FileStorage, FileStorage)> {
        let a = file_storage(&root.join("a").metadata()?)?;
        let b = file_storage(&root.join("b").metadata()?)?;
        let c = file_storage(&root.join("c").metadata()?)?;
        Ok((a, b, c))
    }

    fn check_hard_link_reports_shared_identity_and_link_count() -> io::Result<()> {
        let root = fixture_root()?;
        write_fixture(&root)?;
        let (a, b, c) = read_fixture(&root)?;
        let cleanup = std::fs::remove_dir_all(&root);
        assert_eq!(a.identity(), b.identity());
        assert_ne!(a.identity(), c.identity());
        assert!(a.links() >= 2);
        assert!(b.links() >= 2);
        assert_eq!(c.links(), 1);
        assert_eq!(a.allocated_bytes() % POSIX_BLOCK_BYTES, 0);
        cleanup
    }
}
