//! Adapter loading on a host without a dynamic-loader implementation.

use std::ffi::{OsString, c_int};
use std::path::Path;

use super::abi::{CallbackTable, RoleCallbacks};
pub use super::adapter_io::{AdapterDamageKind, LoadError};

/// A loaded adapter entry. Non-Unix adapter loading is not implemented.
pub struct Adapter;

impl Adapter {
    /// Refuses adapter loading because non-Unix dynamic loading is not implemented.
    ///
    /// # Errors
    ///
    /// Always returns `LoadError::AdapterDamaged`.
    pub fn load(store_root: Option<&Path>) -> Result<Adapter, LoadError> {
        let _ = store_root;
        Err(LoadError::AdapterDamaged(AdapterDamageKind::Load))
    }

    /// Refuses coordinator-copy loading because non-Unix dynamic loading is not implemented.
    ///
    /// # Errors
    ///
    /// Always returns `LoadError::AdapterDamaged`.
    pub fn load_copy(path: &Path) -> Result<Adapter, LoadError> {
        let _ = path;
        Err(LoadError::AdapterDamaged(AdapterDamageKind::Load))
    }

    /// Calls the entry with the leading context argument directly after `argv[0]`.
    pub fn invoke(
        &self,
        args: &[OsString],
        lane: u8,
        callbacks: &CallbackTable,
        report_fd: c_int,
    ) -> c_int {
        let _ = (self, args, lane, callbacks, report_fd);
        101
    }

    /// Non-Unix adapter invocation stub matching the Unix signature.
    pub fn invoke_role<S: RoleCallbacks>(
        &self,
        args: &[OsString],
        lane: u8,
        state: &mut S,
        report_fd: c_int,
    ) -> (c_int, Vec<u8>) {
        let _ = (self, args, lane, state, report_fd);
        (101, Vec::new())
    }
}

/// Non-Unix descriptor write stub.
///
/// # Errors
///
/// Always returns `Unsupported`.
pub fn write_descriptor(fd: c_int, bytes: &[u8]) -> std::io::Result<()> {
    let _ = (fd, bytes);
    Err(std::io::Error::new(
        std::io::ErrorKind::Unsupported,
        "raw descriptor reporting is only supported on Unix hosts",
    ))
}
