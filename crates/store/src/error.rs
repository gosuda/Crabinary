//! Store errors. Each error names the failed path and, for I/O, the operation.

use std::path::PathBuf;

/// A store failure. A corrupt record is a miss for lookup, but a strict
/// read reports it so the caller can rebuild.
#[derive(Debug)]
pub enum StoreError {
    /// The record bytes fail the length or digest check, or do not decode
    /// as a record of the requested kind.
    Corrupt {
        /// The record file that failed verification.
        path: PathBuf,
    },
    /// A record key whose kind does not match the operation.
    InvalidKind {
        /// The record key that does not match.
        key: String,
    },
    /// An entry whose unit key differs from the restart record key.
    MismatchedKey {
        /// The restart record path.
        path: PathBuf,
    },
    /// Reading a record failed for a reason other than absence.
    Read {
        /// The path that could not be read.
        path: PathBuf,
        /// The failed operation: `open`, `read` or `metadata`.
        operation: &'static str,
        /// The OS error number.
        errno: i32,
    },
    /// Creating, writing, syncing, locking or renaming failed. The
    /// previous record at the destination, if any, is unchanged.
    /// S1 write failures (`lock`, `create`, `write`, `sync`, `rename`)
    /// take this variant; the S2 recoverable optional-cache failure is a
    /// separate variant there.
    StoreWriteFailed {
        /// The path the operation acted on.
        path: PathBuf,
        /// The failed operation: `create`, `write`, `sync`, `rename` or
        /// `lock`.
        operation: &'static str,
        /// The OS error number.
        errno: i32,
    },
}

impl std::fmt::Display for StoreError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            StoreError::Corrupt { path } => write!(f, "corrupt record at {}", path.display()),
            StoreError::InvalidKind { key } => write!(f, "record key kind mismatch for {key}"),
            StoreError::MismatchedKey { path } => {
                write!(
                    f,
                    "entry unit key does not match record at {}",
                    path.display()
                )
            }
            StoreError::Read {
                path,
                operation,
                errno,
            }
            | StoreError::StoreWriteFailed {
                path,
                operation,
                errno,
            } => write!(
                f,
                "{operation} failed at {} (errno {errno})",
                path.display()
            ),
        }
    }
}

impl std::error::Error for StoreError {}

impl StoreError {
    /// A write failure at `path` for `operation`.
    pub(crate) fn store_write_failed(
        path: PathBuf,
        operation: &'static str,
        error: &std::io::Error,
    ) -> StoreError {
        StoreError::StoreWriteFailed {
            path,
            operation,
            errno: error.raw_os_error().unwrap_or(0),
        }
    }

    /// The affected path, for a receipt (D51).
    #[must_use]
    pub fn path(&self) -> Option<&PathBuf> {
        match self {
            StoreError::Corrupt { path }
            | StoreError::MismatchedKey { path }
            | StoreError::Read { path, .. }
            | StoreError::StoreWriteFailed { path, .. } => Some(path),
            StoreError::InvalidKind { .. } => None,
        }
    }
}
