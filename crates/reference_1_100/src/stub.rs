//! The adapter entry of a build without the `reference` feature.
//!
//! Such a build holds no compiler and exports no C symbol.

use std::ffi::{c_char, c_int};

/// Refuses every call with status 101.
#[must_use]
pub extern "C" fn crabinary_adapter_v1(
    _argc: c_int,
    _arguments: *const *const c_char,
    _report_fd: c_int,
) -> c_int {
    101
}
