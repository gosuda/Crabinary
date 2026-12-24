#![expect(
    unsafe_code,
    reason = "the adapter C entry reads the caller context and argv under D24"
)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::process::ExitCode;

extern crate rustc_driver;

const CONTEXT_PREFIX: &str = "--crabinary-context=0x";

fn parse_context(text: &str) -> Option<usize> {
    let digits = text.strip_prefix(CONTEXT_PREFIX)?;
    if digits.len() != 16
        || !digits
            .bytes()
            .all(|byte| matches!(byte, b'0'..=b'9' | b'a'..=b'f'))
    {
        return None;
    }
    let address = usize::from_str_radix(digits, 16).ok()?;
    if address == 0 || address % align_of::<EntryContext>() != 0 {
        return None;
    }
    Some(address)
}

fn append_sysroot(args: &mut Vec<String>) {
    if !args
        .iter()
        .any(|arg| arg == "--sysroot" || arg.starts_with("--sysroot="))
    {
        let rustup_home = std::env::var_os("RUSTUP_HOME")
            .filter(|value| !value.is_empty())
            .map_or_else(
                || {
                    std::path::PathBuf::from(
                        std::env::var_os("HOME")
                            .filter(|value| !value.is_empty())
                            .unwrap_or_default(),
                    )
                    .join(".rustup")
                },
                std::path::PathBuf::from,
            );
        let sysroot = rustup_home.join("toolchains/1.100.1-x86_64-unknown-linux-gnu");
        args.push("--sysroot".to_owned());
        args.push(sysroot.to_string_lossy().into_owned());
    }
}

/// The entry called by the role loader (D24).
///
/// # Safety
///
/// `argv` must point to `argc` valid nul-terminated strings; the context address in `argv[1]` must point to an aligned live `EntryContext`, and `callbacks` in that context must be valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crabinary_adapter_v1(
    argc: c_int,
    arguments: *const *const c_char,
    _report_fd: c_int,
) -> c_int {
    if argc < 2 || arguments.is_null() {
        return 101;
    }
    let Ok(count) = usize::try_from(argc) else {
        return 101;
    };
    let mut strings = Vec::with_capacity(count);
    for index in 0..count {
        // SAFETY: argc bounds the pointer array and each element is a valid nul-terminated string.
        let raw = unsafe { *arguments.add(index) };
        if raw.is_null() {
            return 101;
        }
        // SAFETY: raw is a valid nul-terminated C string from argv.
        let text = unsafe { CStr::from_ptr(raw) };
        let Ok(text) = std::str::from_utf8(text.to_bytes()) else {
            return 101;
        };
        strings.push(text.to_owned());
    }
    let Some(address) = parse_context(&strings[1]) else {
        return 101;
    };
    // SAFETY: the address was checked non-zero and aligned; D24 requires the role to pass a live EntryContext.
    let context = unsafe { &*(address as *const EntryContext) };
    if context.callbacks.is_null() {
        return 101;
    }
    // SAFETY: callbacks was checked non-null; D24 requires the role to pass a live CallbackTable.
    let callback_table = unsafe { &*context.callbacks };
    if !callback_table.complete() {
        return 101;
    }
    let Some(kind) = crate::backend::BackendKind::from_lane_byte(context.lane) else {
        return 101;
    };
    let Some(callback_fns) = callback_table.functions() else {
        return 101;
    };
    let mut compiler_args = Vec::with_capacity(strings.len() - 1);
    compiler_args.push(strings[0].clone());
    compiler_args.extend(strings.iter().skip(2).cloned());
    append_sysroot(&mut compiler_args);
    let analysis_arguments = compiler_args.clone();
    let result = std::panic::catch_unwind(|| {
        rustc_driver::catch_with_exit_code(|| {
            let mut callbacks =
                crate::backend::AdapterCallbacks::new(kind, callback_fns, analysis_arguments);
            rustc_driver::run_compiler(&compiler_args, &mut callbacks);
        })
    });
    match result {
        Ok(code) if code == ExitCode::SUCCESS => 0,
        Ok(_) => 1,
        Err(_) => 101,
    }
}

/// A reply produced by a callback.
#[repr(C)]
pub struct Reply {
    /// Pointer to the reply data.
    pub ptr: *const u8,
    /// Length of the reply data, in bytes.
    pub len: usize,
}

/// A callback invoked by the adapter.
pub type Callback = extern "C" fn(
    state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> c_int;

/// The callback table passed by the role.
#[repr(C)]
pub struct CallbackTable {
    /// Opaque state passed through to each callback.
    pub state: *mut c_void,
    /// Callback used to verify a request.
    pub verify: Option<Callback>,
    /// Callback used to generate a reply.
    pub generate: Option<Callback>,
    /// Callback used to read an instance.
    pub read_instance: Option<Callback>,
    /// Callback used to publish an instance.
    pub publish_instance: Option<Callback>,
    /// Callback used to report a miss.
    pub report_miss: Option<Callback>,
}

impl CallbackTable {
    fn complete(&self) -> bool {
        self.verify.is_some()
            && self.generate.is_some()
            && self.read_instance.is_some()
            && self.publish_instance.is_some()
            && self.report_miss.is_some()
    }

    /// Copy the callback functions from this table, if every callback is present.
    #[must_use]
    pub fn functions(&self) -> Option<CallbackFns> {
        Some(CallbackFns {
            verify: self.verify?,
            generate: self.generate?,
            read_instance: self.read_instance?,
            publish_instance: self.publish_instance?,
            report_miss: self.report_miss?,
        })
    }
}

/// The callback functions copied from a validated callback table.
#[derive(Clone, Copy, Debug)]
pub struct CallbackFns {
    /// Callback used to verify a request.
    pub verify: Callback,
    /// Callback used to generate a reply.
    pub generate: Callback,
    /// Callback used to read an instance.
    pub read_instance: Callback,
    /// Callback used to publish an instance.
    pub publish_instance: Callback,
    /// Callback used to report a miss.
    pub report_miss: Callback,
}

/// Invoke a callback with a null state and copy its reply bytes.
///
/// Returns the bytes in the reply reported by the callback on success.
///
/// # Errors
///
/// Returns the callback's nonzero status as an error, or `101` if the callback
/// reports a nonzero reply length with a null reply pointer.
pub fn invoke_callback(callback: Callback, request: &[u8]) -> Result<Vec<u8>, i32> {
    let mut reply = Reply {
        ptr: std::ptr::null(),
        len: 0,
    };
    let status = callback(
        std::ptr::null_mut(),
        request.as_ptr(),
        request.len(),
        &raw mut reply,
    );
    if status != 0 {
        return Err(status);
    }
    if reply.len == 0 {
        return Ok(Vec::new());
    }
    if reply.ptr.is_null() {
        return Err(101);
    }
    // SAFETY: the callback reported `reply.len` bytes at `reply.ptr`.
    let bytes = unsafe { std::slice::from_raw_parts(reply.ptr, reply.len) };
    Ok(bytes.to_vec())
}

/// The entry context placed in memory by the role.
#[repr(C)]
pub struct EntryContext {
    callbacks: *const CallbackTable,
    options: *const core::ffi::c_void,
    lane: u8,
}

#[cfg(test)]
mod tests {
    use super::{CallbackTable, EntryContext, Reply, crabinary_adapter_v1, parse_context};
    use std::ffi::{CString, c_char, c_int, c_void};

    extern "C" fn stub_callback(
        _state: *mut c_void,
        _request: *const u8,
        _request_len: usize,
        _reply: *mut Reply,
    ) -> c_int {
        0
    }

    fn valid_context(context: &EntryContext) -> String {
        let address = std::ptr::addr_of!(*context).addr();
        format!("--crabinary-context=0x{address:016x}")
    }

    fn call_entry(arguments: &[&str]) -> c_int {
        let c_strings: Vec<CString> = arguments
            .iter()
            .map(|argument| CString::new(*argument).expect("test argument contains a NUL byte"))
            .collect();
        let pointers: Vec<*const c_char> =
            c_strings.iter().map(|argument| argument.as_ptr()).collect();
        let argc = c_int::try_from(pointers.len()).expect("test argument count fits in c_int");
        // SAFETY: pointers point to the CString values above, which outlive the call,
        // and each CString is a valid nul-terminated string.
        unsafe { crabinary_adapter_v1(argc, pointers.as_ptr(), -1) }
    }

    fn check_rejects_invalid_context_forms() {
        let callbacks = CallbackTable {
            state: std::ptr::null_mut(),
            verify: Some(stub_callback),
            generate: Some(stub_callback),
            read_instance: Some(stub_callback),
            publish_instance: Some(stub_callback),
            report_miss: Some(stub_callback),
        };
        let context = EntryContext {
            callbacks: std::ptr::addr_of!(callbacks),
            options: std::ptr::null(),
            lane: 0,
        };
        let address = std::ptr::addr_of!(context).addr();
        let valid = valid_context(&context);
        assert_eq!(parse_context(&valid), Some(address));
        let misaligned = format!("--crabinary-context=0x{:016x}", address + 1);
        let invalid_forms: Vec<String> = vec![
            String::new(),
            "adapter".to_owned(),
            valid.trim_start_matches("--crabinary-context=").to_owned(),
            "--crabinary-context=".to_owned(),
            valid[..valid.len() - 1].to_owned(),
            format!("{valid}0"),
            "--crabinary-context=0x0000000000000000".to_owned(),
            "--crabinary-context=0x000000000000000A".to_owned(),
            "--crabinary-context=0x000000000000000g".to_owned(),
            "--crabinary-context=0X0000000000000001".to_owned(),
            misaligned,
        ];
        for invalid in &invalid_forms {
            assert_eq!(
                call_entry(&["adapter", invalid.as_str()]),
                101,
                "invalid context form should be rejected: {invalid:?}"
            );
        }
    }

    #[test]
    fn rejects_invalid_context_forms() {
        check_rejects_invalid_context_forms();
    }
}
