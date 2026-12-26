//! Adapter loading on a host without a dynamic-loader implementation.

use std::ffi::{OsString, c_int, c_void};
use std::path::Path;

use super::abi::{CallbackOutcome, CallbackTable, Reply, RoleCallbacks};
pub use super::adapter_io::{AdapterDamageKind, LoadError};

/// A loaded adapter entry. Non-Unix adapter loading is not implemented.
pub struct Adapter;

impl Adapter {
    /// Refuses adapter loading because non-Unix dynamic loading is not implemented.
    ///
    /// # Errors
    ///
    /// Returns [`LoadError::StoreMissing`] when `store_root` is `None`, or [`LoadError::AdapterDamaged`].
    pub fn load(store_root: Option<&Path>) -> Result<Adapter, LoadError> {
        let root = store_root.ok_or(LoadError::StoreMissing)?;
        if root.as_os_str().is_empty() {
            return Err(LoadError::StoreWriteFailed(root.to_path_buf()));
        }
        Err(LoadError::AdapterDamaged(AdapterDamageKind::Load))
    }

    /// Refuses coordinator-copy loading because non-Unix dynamic loading is not implemented.
    ///
    /// # Errors
    ///
    /// Always returns `LoadError::AdapterDamaged`.
    pub fn load_copy(path: &Path) -> Result<Adapter, LoadError> {
        if path.as_os_str().is_empty() {
            return Err(LoadError::AdapterDamaged(AdapterDamageKind::Digest));
        }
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
        let reply = Reply {
            ptr: std::ptr::null(),
            len: 0,
        };
        let _ = (
            self,
            args,
            lane,
            callbacks.state,
            callbacks.verify,
            callbacks.generate,
            callbacks.read_instance,
            callbacks.publish_instance,
            callbacks.report_miss,
            reply.ptr,
            reply.len,
            report_fd,
        );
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
        if lane == u8::MAX {
            typecheck_callbacks(state);
        }
        let table = CallbackTable {
            state: std::ptr::null_mut(),
            verify: stub_callback,
            generate: stub_callback,
            read_instance: stub_callback,
            publish_instance: stub_callback,
            report_miss: stub_callback,
        };
        (self.invoke(args, lane, &table, report_fd), Vec::new())
    }
}

extern "C" fn stub_callback(
    state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> c_int {
    let _ = (state, request, request_len, reply);
    2
}

fn typecheck_callbacks<S: RoleCallbacks>(state: &mut S) {
    for out in [
        state.on_verify(&[]),
        state.on_generate(&[]),
        state.on_read_instance(&[]),
        state.on_publish_instance(&[]),
        state.on_report_miss(&[]),
    ] {
        consume_outcome(state, out);
    }
}

fn consume_outcome<S: RoleCallbacks>(state: &mut S, out: CallbackOutcome) {
    match out {
        CallbackOutcome::Ok(buf) | CallbackOutcome::Refuse(buf) => {
            let _ = state.set_reply(buf);
        }
        CallbackOutcome::Error => state.on_generate_panic(),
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
