//! Owner-private filesystem operations.

mod artifact;

#[cfg(unix)]
use std::fs::OpenOptions;
use std::fs::{File, Metadata};
use std::io;
use std::path::Path;

pub use artifact::{
    directory_allows_execution, ensure_trusted_artifact, ensure_trusted_temp_parent,
    is_owned_by_effective_user, is_owner_only_writable,
};

/// Reports whether `metadata` carries at least one Unix executable permission bit (`0o111`).
#[cfg(unix)]
#[must_use]
pub fn is_executable_metadata(metadata: &Metadata) -> bool {
    use std::os::unix::fs::PermissionsExt as _;

    metadata.permissions().mode() & 0o111 != 0
}

/// Reports whether `metadata` carries an executable mode bit on non-Unix hosts (`false`).
#[cfg(not(unix))]
#[must_use]
pub fn is_executable_metadata(metadata: &Metadata) -> bool {
    let _ = metadata;
    false
}

/// Returns a deterministic caller-identity token suitable for naming caller-owned subdirectories
/// inside a shared parent directory (for example `receipt-auth-<token>`).
#[cfg(unix)]
#[must_use]
pub fn caller_scope_tag() -> String {
    effective_uid().map_or_else(|| String::from("uid-unknown"), |uid| uid.to_string())
}

/// Returns a deterministic caller-identity token suitable for naming caller-owned subdirectories
/// inside a shared parent directory on non-Unix hosts.
#[cfg(not(unix))]
#[must_use]
pub fn caller_scope_tag() -> String {
    let raw = std::env::var("USERNAME")
        .or_else(|_| std::env::var("USER"))
        .unwrap_or_else(|_| String::from("user"));
    let sanitized: String = raw
        .chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() || matches!(ch, '-' | '_') {
                ch
            } else {
                '_'
            }
        })
        .collect();
    if sanitized.is_empty() {
        String::from("user")
    } else {
        sanitized
    }
}

/// Creates `path` recursively as a private directory of its current effective user.
///
/// On the qualified Linux bootstrap host newly created directories receive mode
/// `0700`; the mode of an existing directory is unchanged. The directory owner
/// must be the current effective user. A host without ownership evidence has no
/// implementation.
///
/// # Errors
///
/// Returns the host error, `PermissionDenied` when another user owns `path`, or
/// `Unsupported` when the host cannot establish ownership.
#[cfg(target_os = "linux")]
pub fn ensure_owned_private_directory(path: &Path) -> io::Result<()> {
    use std::os::unix::fs::{DirBuilderExt, MetadataExt};

    std::fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(path)?;
    let owner = std::fs::metadata(path)?.uid();
    let effective = effective_uid().ok_or_else(|| {
        io::Error::new(
            io::ErrorKind::Unsupported,
            "effective user identity is unavailable",
        )
    })?;
    if owner != effective {
        return Err(io::Error::new(
            io::ErrorKind::PermissionDenied,
            "directory owner differs from the effective user",
        ));
    }
    Ok(())
}

/// Creates `path` recursively as a private directory of its current effective user.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no qualified ownership implementation.
#[cfg(not(target_os = "linux"))]
pub fn ensure_owned_private_directory(path: &Path) -> io::Result<()> {
    let _ = path;
    Err(unsupported())
}

/// Opens `path` for reading and writing, creating it as a private file when absent.
///
/// On Unix a newly created file receives mode `0600`; an existing file is not
/// truncated and its mode is unchanged.
///
/// # Errors
///
/// Returns the host error, or `Unsupported` on a host with no private-file mode
/// implementation.
#[cfg(unix)]
pub fn open_private_update_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .create(true)
        .truncate(false)
        .read(true)
        .write(true)
        .mode(0o600)
        .open(path)
}

/// Opens `path` for reading and writing, creating it as a private file when absent.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no private-file mode implementation.
#[cfg(not(unix))]
pub fn open_private_update_file(path: &Path) -> io::Result<File> {
    let _ = path;
    Err(unsupported())
}

/// Creates `path` as a new private append-only file.
///
/// The operation fails with `AlreadyExists` when `path` exists. On Unix a new
/// file receives mode `0600`.
///
/// # Errors
///
/// Returns the host error, or `Unsupported` on a host with no private-file mode
/// implementation.
#[cfg(unix)]
pub fn create_private_append_file(path: &Path) -> io::Result<File> {
    use std::os::unix::fs::OpenOptionsExt;

    OpenOptions::new()
        .append(true)
        .create_new(true)
        .mode(0o600)
        .open(path)
}

/// Creates `path` as a new private append-only file.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no private-file mode implementation.
#[cfg(not(unix))]
pub fn create_private_append_file(path: &Path) -> io::Result<File> {
    let _ = path;
    Err(unsupported())
}

/// Syncs the directory `path` to durable storage.
///
/// # Errors
///
/// Returns the host error, or `Unsupported` on a host with no directory-sync
/// implementation.
#[cfg(unix)]
pub fn sync_directory(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Syncs the directory `path` to durable storage.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no directory-sync implementation.
#[cfg(not(unix))]
pub fn sync_directory(path: &Path) -> io::Result<()> {
    let _ = path;
    Err(unsupported())
}

#[cfg(target_os = "linux")]
pub(super) fn effective_uid() -> Option<u32> {
    use std::os::unix::fs::MetadataExt;

    parse_proc_status_id("Uid:").or_else(|| {
        std::fs::metadata("/proc/self")
            .ok()
            .map(|metadata| metadata.uid())
    })
}

#[cfg(all(unix, not(target_os = "linux")))]
pub(super) fn effective_uid() -> Option<u32> {
    static EUID: std::sync::OnceLock<Option<u32>> = std::sync::OnceLock::new();
    *EUID.get_or_init(query_unix_effective_uid)
}

#[cfg(all(unix, not(target_os = "linux")))]
fn query_unix_effective_uid() -> Option<u32> {
    for tool in ["/usr/bin/id", "id"] {
        if let Ok(out) = std::process::Command::new(tool).arg("-u").output()
            && out.status.success()
            && let Ok(text) = std::str::from_utf8(&out.stdout)
            && let Ok(uid) = text.trim().parse::<u32>()
        {
            return Some(uid);
        }
    }
    None
}

#[cfg(target_os = "linux")]
fn parse_proc_status_id(prefix: &str) -> Option<u32> {
    std::fs::read_to_string("/proc/self/status")
        .ok()
        .and_then(|status| {
            status.lines().find_map(|line| {
                line.strip_prefix(prefix)?
                    .split_whitespace()
                    .nth(1)?
                    .parse()
                    .ok()
            })
        })
}

#[cfg(any(not(unix), not(target_os = "linux")))]
fn unsupported() -> io::Error {
    io::Error::new(
        io::ErrorKind::Unsupported,
        "host private-file primitive is not implemented",
    )
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::*;

    #[cfg(target_os = "linux")]
    fn root(tag: &str) -> std::path::PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "platform-private-{tag}-{}-{nanos}",
            crate::process::current_process_id()
        ))
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn the_effective_user_matches_the_host_identity_tool() {
        check_the_effective_user_matches_the_host_identity_tool();
    }

    #[cfg(target_os = "linux")]
    fn check_the_effective_user_matches_the_host_identity_tool() {
        let output = std::process::Command::new("id").arg("-u").output().unwrap();
        assert!(output.status.success());
        let text = String::from_utf8(output.stdout).unwrap();
        let expected: u32 = text.trim().parse().unwrap();
        assert_eq!(effective_uid(), Some(expected));
        assert_eq!(caller_scope_tag(), expected.to_string());
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn an_owned_private_directory_has_owner_only_mode() {
        check_an_owned_private_directory_has_owner_only_mode();
    }

    #[cfg(target_os = "linux")]
    fn check_an_owned_private_directory_has_owner_only_mode() {
        use std::os::unix::fs::PermissionsExt;

        let root = root("directory").join("nested/deeper");
        ensure_owned_private_directory(&root).unwrap();
        let mode = root.metadata().unwrap().permissions().mode();
        let _ = std::fs::remove_dir_all(root.parent().unwrap().parent().unwrap());
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn concurrent_private_directory_creators_all_succeed() {
        check_concurrent_private_directory_creators_all_succeed();
    }

    #[cfg(target_os = "linux")]
    fn spawn_creation(
        barrier: std::sync::Arc<std::sync::Barrier>,
        root: std::sync::Arc<std::path::PathBuf>,
    ) -> std::thread::JoinHandle<bool> {
        std::thread::spawn(move || create_after_barrier(&barrier, &root))
    }

    #[cfg(target_os = "linux")]
    fn create_after_barrier(barrier: &std::sync::Barrier, root: &std::path::Path) -> bool {
        barrier.wait();
        ensure_owned_private_directory(root).is_ok()
    }

    #[cfg(target_os = "linux")]
    fn check_concurrent_private_directory_creators_all_succeed() {
        use std::os::unix::fs::PermissionsExt;

        let root = std::sync::Arc::new(root("race").join("nested/deeper"));
        let barrier = std::sync::Arc::new(std::sync::Barrier::new(8));
        let mut creators = Vec::new();
        for _ in 0..8 {
            creators.push(spawn_creation(
                std::sync::Arc::clone(&barrier),
                std::sync::Arc::clone(&root),
            ));
        }
        let results: Vec<bool> = creators
            .into_iter()
            .map(|creator| creator.join().unwrap())
            .collect();
        let mode = root.metadata().unwrap().permissions().mode();
        let _ = std::fs::remove_dir_all(root.parent().unwrap().parent().unwrap());
        assert_eq!(results, [true; 8]);
        assert_eq!(mode & 0o777, 0o700);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn private_files_keep_content_and_owner_only_mode() {
        check_private_files_keep_content_and_owner_only_mode();
    }

    #[cfg(target_os = "linux")]
    fn check_private_files_keep_content_and_owner_only_mode() {
        use std::io::Write as _;
        use std::os::unix::fs::PermissionsExt;

        let root = root("files");
        std::fs::create_dir_all(&root).unwrap();
        let update = root.join("lock");
        let mut file = open_private_update_file(&update).unwrap();
        file.write_all(b"kept").unwrap();
        drop(file);
        let update_mode = update.metadata().unwrap().permissions().mode();
        let reopened = open_private_update_file(&update).unwrap();
        drop(reopened);
        let append = root.join("ledger");
        let first = create_private_append_file(&append).unwrap();
        drop(first);
        let append_mode = append.metadata().unwrap().permissions().mode();
        let second = create_private_append_file(&append).unwrap_err();
        sync_directory(&root).unwrap();

        let contents = std::fs::read(&update).unwrap();
        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(contents, b"kept");
        assert_eq!(update_mode & 0o777, 0o600);
        assert_eq!(append_mode & 0o777, 0o600);
        assert_eq!(second.kind(), std::io::ErrorKind::AlreadyExists);
    }
}
