//! The binary interface records of the compiler adapter.

use std::ffi::{c_int, c_void};

/// One callback of the compiler adapter.
pub type Callback = extern "C" fn(
    state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> c_int;

/// The callback table passed to the adapter entry.
#[repr(C)]
pub struct CallbackTable {
    /// The role state pointer.
    pub state: *mut c_void,
    /// Verify an instance body.
    pub verify: Callback,
    /// Generate code from a verified body.
    pub generate: Callback,
    /// Read an instance record.
    pub read_instance: Callback,
    /// Publish an instance record.
    pub publish_instance: Callback,
    /// Report a capability miss.
    pub report_miss: Callback,
}

/// A reply owned by the role until the next callback call.
#[repr(C)]
pub struct Reply {
    /// The reply bytes.
    pub ptr: *const u8,
    /// The reply length.
    pub len: usize,
}
