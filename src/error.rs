//! Typed errors crossing module and process boundaries in Crabinary.

use std::path::PathBuf;

use thiserror::Error;

/// Failure returned by Crabinary planning, caching, execution, wire, or LSP operations.
#[derive(Debug, Error)]
pub enum CrabinaryError {
    /// Operating system I/O failure annotated with the action and optional path.
    #[error("{context}{}: {source}", path.as_ref().map_or_else(String::new, |p| format!(" ({})", p.display())))]
    Io {
        /// Short label for the attempted operation.
        context: &'static str,
        /// Target filesystem path when one applies.
        path: Option<PathBuf>,
        /// Underlying operating system error.
        #[source]
        source: std::io::Error,
    },

    /// Binary frame ended before delivering the required byte count.
    #[error("wire frame truncated: needed {needed} bytes, {remaining} remaining")]
    WireTruncated {
        /// Number of bytes required to decode the next field.
        needed: usize,
        /// Number of bytes still unread in the buffer.
        remaining: usize,
    },

    /// Binary frame contained unread bytes after the expected payload ended.
    #[error("wire frame contained {0} trailing bytes")]
    WireTrailingBytes(usize),

    /// Binary frame exceeded the caller's maximum length or fixed-width length prefix.
    #[error("wire frame length {length} exceeds maximum {limit}")]
    WireLengthExceeded {
        /// Observed or requested byte or element count.
        length: usize,
        /// Maximum permitted count.
        limit: usize,
    },

    /// Binary frame carried an unrecognized discriminant tag.
    #[error("invalid wire tag {tag} for {kind}")]
    WireInvalidTag {
        /// Type name whose discriminant failed validation.
        kind: &'static str,
        /// Raw discriminant byte read from the frame.
        tag: u8,
    },

    /// Binary string slice was not valid UTF-8.
    #[error("invalid UTF-8 in wire string: {0}")]
    WireInvalidUtf8(#[from] std::str::Utf8Error),

    /// Caller supplied malformed data at a validation boundary.
    #[error("invalid input for {context}: {detail}")]
    InvalidInput {
        /// Subsystem or invariant that rejected the input.
        context: &'static str,
        /// Specific reason for rejection.
        detail: String,
    },

    /// Manifest text violated syntax or schema rules.
    #[error("manifest error in {}:{line}: {message}", path.display())]
    Manifest {
        /// Path of the offending manifest file.
        path: PathBuf,
        /// One-based line number where the error occurred.
        line: usize,
        /// Diagnostic description.
        message: String,
    },

    /// Lockfile text violated syntax or schema rules.
    #[error("lockfile error in {}: {message}", path.display())]
    Lockfile {
        /// Path of the offending lockfile.
        path: PathBuf,
        /// Diagnostic description.
        message: String,
    },

    /// Operation required workspace trust that the caller did not grant.
    #[error("trust denied for {operation} in {}", workspace.display())]
    TrustDenied {
        /// Root directory of the untrusted workspace.
        workspace: PathBuf,
        /// Name of the blocked operation.
        operation: &'static str,
    },

    /// Cached artifact or manifest failed integrity or format checks.
    #[error("corrupt cache entry {digest}: {detail}")]
    CacheCorrupt {
        /// Hex digest identifying the affected entry.
        digest: String,
        /// Reason the entry was isolated.
        detail: String,
    },

    /// Two concurrent writers produced conflicting outputs for one deterministic key.
    #[error("conflicting deterministic cache entry {key}: {detail}")]
    CacheConflict {
        /// Cache key identifier.
        key: String,
        /// Summary of the isolated mismatch.
        detail: String,
    },

    /// Compiler adapter returned an invalid or unexpected IPC response.
    #[error("adapter protocol error: {detail}")]
    AdapterProtocol {
        /// Description of the protocol mismatch.
        detail: String,
    },

    /// Compiler adapter exited unsuccessfully.
    #[error("adapter failed (status {status:?}): {detail}")]
    AdapterFailed {
        /// Exit code when terminated normally.
        status: Option<i32>,
        /// Captured error text or reason.
        detail: String,
    },

    /// Required Crabinary executable could not be resolved on disk.
    #[error("binary `{name}` not found; searched: {searched}")]
    BinaryNotFound {
        /// Expected executable file name.
        name: &'static str,
        /// Formatted list of candidate locations checked.
        searched: String,
    },

    /// External or child process failed to launch or returned a non-zero status.
    #[error("process `{program}` failed: {detail}")]
    Process {
        /// Executable name or path.
        program: String,
        /// Error details.
        detail: String,
    },

    /// Language server JSON-RPC or coordinator protocol error with numeric code.
    #[error("protocol error {code}: {message}")]
    Protocol {
        /// Numeric protocol error code.
        code: i32,
        /// Human-readable error message.
        message: String,
    },

    /// Request was cancelled before completion.
    #[error("operation cancelled")]
    Cancelled,

    /// Requested Cargo or toolchain feature falls outside the native path.
    #[error("unsupported {feature}: {detail}")]
    Unsupported {
        /// Feature category name.
        feature: &'static str,
        /// Specific construct that requires fallback.
        detail: String,
    },

    /// Operation is staged for a later implementation wave.
    #[error("not yet implemented: {0}")]
    Unimplemented(&'static str),
}

impl CrabinaryError {
    /// Wraps an I/O error with an operation label and filesystem path.
    #[must_use]
    pub fn io_path(
        context: &'static str,
        path: impl Into<PathBuf>,
        source: std::io::Error,
    ) -> Self {
        Self::Io {
            context,
            path: Some(path.into()),
            source,
        }
    }

    /// Wraps an I/O error that has no associated filesystem path.
    #[must_use]
    pub fn io(context: &'static str, source: std::io::Error) -> Self {
        Self::Io {
            context,
            path: None,
            source,
        }
    }
}
