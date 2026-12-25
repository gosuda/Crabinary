//! Adapter loading on a host without a dynamic-loader implementation.

use std::ffi::c_int;
use std::path::Path;

use super::abi::CallbackTable;

/// Why the adapter could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// The host has no adapter dynamic-loader implementation.
    AdapterDamaged,
}

impl LoadError {
    /// Formats the D31 diagnostic line for standard error.
    #[must_use]
    pub fn diagnostic(&self) -> String {
        match self {
            LoadError::AdapterDamaged => {
                format!("crab: AdapterDamaged: {self}: run on a supported Unix host")
            }
        }
    }
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::AdapterDamaged => {
                formatter.write_str("adapter loading is not implemented on this host")
            }
        }
    }
}

impl std::error::Error for LoadError {}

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
        Err(LoadError::AdapterDamaged)
    }

    /// Refuses coordinator-copy loading because non-Unix dynamic loading is not implemented.
    ///
    /// # Errors
    ///
    /// Always returns `LoadError::AdapterDamaged`.
    pub fn load_copy(path: &Path) -> Result<Adapter, LoadError> {
        let _ = path;
        Err(LoadError::AdapterDamaged)
    }

    /// Calls the entry with the leading context argument directly after `argv[0]`.
    ///
    /// Non-Unix adapter loading is not implemented.
    pub fn invoke(
        &self,
        args: &[std::ffi::OsString],
        lane: u8,
        callbacks: &CallbackTable,
        report_fd: c_int,
    ) -> c_int {
        let _ = (self, args, lane, callbacks, report_fd);
        101
    }
}
