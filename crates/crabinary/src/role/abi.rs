//! The binary interface records and safe dispatch contract of the compiler adapter.

use std::ffi::{c_int, c_void};

/// One callback of the compiler adapter.
pub type Callback = extern "C" fn(
    state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> c_int;

/// The callback table passed to the adapter entry (D24, D51).
#[repr(C)]
pub struct CallbackTable {
    /// The role state pointer.
    pub state: *mut c_void,
    /// Verify an instance body or check unit capabilities.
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

/// Safe outcome returned by one [`RoleCallbacks`] handler before FFI status conversion.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallbackOutcome {
    /// Return status `0` with reply bytes.
    Ok(Vec<u8>),
    /// Return status `1` (typed refusal or cache miss) with reply bytes.
    Refuse(Vec<u8>),
    /// Return status `2` (error).
    Error,
}

/// Safe callback implementation driven by the FFI trampolines in `loader`.
pub trait RoleCallbacks {
    /// Handles `CallbackTable::verify`.
    fn on_verify(&mut self, request: &[u8]) -> CallbackOutcome;

    /// Handles `CallbackTable::generate`.
    fn on_generate(&mut self, request: &[u8]) -> CallbackOutcome;

    /// Handles `CallbackTable::read_instance`.
    fn on_read_instance(&mut self, request: &[u8]) -> CallbackOutcome;

    /// Handles `CallbackTable::publish_instance`.
    fn on_publish_instance(&mut self, request: &[u8]) -> CallbackOutcome;

    /// Handles `CallbackTable::report_miss`.
    fn on_report_miss(&mut self, request: &[u8]) -> CallbackOutcome;

    /// Records a caught panic inside `on_generate` before the trampoline returns `2` (Lane rule 13).
    fn on_generate_panic(&mut self);

    /// Stores `bytes` inside the role until the next callback call and returns `(ptr, len)`.
    fn set_reply(&mut self, bytes: Vec<u8>) -> (*const u8, usize);
}

pub(super) extern "C" fn cb_verify<S: RoleCallbacks>(
    state: *mut c_void,
    req: *const u8,
    len: usize,
    reply: *mut Reply,
) -> c_int {
    super::loader::dispatch::<S>(state, req, len, reply, false, S::on_verify)
}

pub(super) extern "C" fn cb_generate<S: RoleCallbacks>(
    state: *mut c_void,
    req: *const u8,
    len: usize,
    reply: *mut Reply,
) -> c_int {
    super::loader::dispatch::<S>(state, req, len, reply, true, S::on_generate)
}

pub(super) extern "C" fn cb_read_instance<S: RoleCallbacks>(
    state: *mut c_void,
    req: *const u8,
    len: usize,
    reply: *mut Reply,
) -> c_int {
    super::loader::dispatch::<S>(state, req, len, reply, false, S::on_read_instance)
}

pub(super) extern "C" fn cb_publish_instance<S: RoleCallbacks>(
    state: *mut c_void,
    req: *const u8,
    len: usize,
    reply: *mut Reply,
) -> c_int {
    super::loader::dispatch::<S>(state, req, len, reply, false, S::on_publish_instance)
}

pub(super) extern "C" fn cb_report_miss<S: RoleCallbacks>(
    state: *mut c_void,
    req: *const u8,
    len: usize,
    reply: *mut Reply,
) -> c_int {
    super::loader::dispatch::<S>(state, req, len, reply, false, S::on_report_miss)
}

impl super::loader::Adapter {
    /// Invokes the adapter with typed [`RoleCallbacks`], buffering stderr diagnostics for `ProductCode` and receipt persistence (D21, D51).
    pub fn invoke_role<S: RoleCallbacks>(
        &self,
        args: &[std::ffi::OsString],
        lane: u8,
        state: &mut S,
        report_fd: c_int,
    ) -> (c_int, Vec<u8>) {
        let table = CallbackTable {
            state: std::ptr::from_mut(state).cast(),
            verify: cb_verify::<S>,
            generate: cb_generate::<S>,
            read_instance: cb_read_instance::<S>,
            publish_instance: cb_publish_instance::<S>,
            report_miss: cb_report_miss::<S>,
        };
        let capture_receipts =
            std::env::var_os("CRABINARY_RECEIPTS").is_some_and(|v| !v.is_empty());
        if lane != 0 && !capture_receipts {
            return (self.invoke(args, lane, &table, report_fd), Vec::new());
        }
        super::loader::invoke_capturing_stderr(self, args, lane, &table, report_fd)
    }
}
