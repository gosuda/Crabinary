#![expect(
    unsafe_code,
    reason = "the adapter C entry reads the caller context and argv under D24"
)]

use std::ffi::{CStr, c_char, c_int, c_void};
use std::process::ExitCode;

extern crate rustc_driver;

const CONTEXT_PREFIX: &str = "--crabinary-context=0x";

/// One callback pointer in [`CallbackTable`] (D24).
pub type Callback = extern "C" fn(
    state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> c_int;

/// A borrowed reply buffer owned by the role until the next callback call.
#[repr(C)]
pub struct Reply {
    /// Pointer to the reply payload bytes, or null when empty.
    pub ptr: *const u8,
    /// Number of bytes at `ptr`.
    pub len: usize,
}

/// The five-callback table passed by the compiler role in [`EntryContext`] (D24, D51).
#[repr(C)]
pub struct CallbackTable {
    /// Opaque role state pointer forwarded to each callback.
    pub state: *mut c_void,
    /// Verifies one B5 instance or checks unit capabilities.
    pub verify: Option<Callback>,
    /// Lowers verified instance bytes to relocatable object bytes.
    pub generate: Option<Callback>,
    /// Reads cached object bytes for an instance key.
    pub read_instance: Option<Callback>,
    /// Publishes generated object bytes under an instance key.
    pub publish_instance: Option<Callback>,
    /// Reports a capability miss and the session's non-secret source digests.
    pub report_miss: Option<Callback>,
}

/// The entry context placed in role memory and referenced by `--crabinary-context=0x...`.
#[repr(C)]
pub struct EntryContext {
    callbacks: *const CallbackTable,
    options: *const c_void,
    lane: u8,
}

/// Safe owned outcome of one callback invocation across the FFI boundary.
#[derive(Clone, Debug, PartialEq, Eq)]
pub enum CallbackReply {
    /// Status `0`: call succeeded with owned reply bytes.
    Ok(Vec<u8>),
    /// Status `1`: typed refusal or cache miss with owned reply bytes.
    Refuse(Vec<u8>),
    /// Status `2` (or any other code): error or caught panic.
    Error,
}

/// Safe handle wrapping the borrowed [`CallbackTable`] during one `crabinary_adapter_v1` call.
#[derive(Clone, Copy, Debug)]
pub struct HostCallbacks {
    state_addr: usize,
    verify: Callback,
    generate: Callback,
    read_instance: Callback,
    publish_instance: Callback,
    report_miss: Callback,
}

impl HostCallbacks {
    fn from_table(table: &CallbackTable) -> Option<Self> {
        Some(Self {
            state_addr: table.state.expose_provenance(),
            verify: table.verify?,
            generate: table.generate?,
            read_instance: table.read_instance?,
            publish_instance: table.publish_instance?,
            report_miss: table.report_miss?,
        })
    }

    /// Invokes `CallbackTable::verify` and copies the reply bytes.
    #[must_use]
    pub fn verify(self, request: &[u8]) -> CallbackReply {
        self.call(request, self.verify)
    }

    /// Invokes `CallbackTable::generate` and copies the reply bytes.
    #[must_use]
    pub fn generate(self, request: &[u8]) -> CallbackReply {
        self.call(request, self.generate)
    }

    /// Invokes `CallbackTable::read_instance` and copies the reply bytes.
    #[must_use]
    pub fn read_instance(self, request: &[u8]) -> CallbackReply {
        self.call(request, self.read_instance)
    }

    /// Invokes `CallbackTable::publish_instance` and copies the reply bytes.
    #[must_use]
    pub fn publish_instance(self, request: &[u8]) -> CallbackReply {
        self.call(request, self.publish_instance)
    }

    /// Invokes `CallbackTable::report_miss` and copies the reply bytes.
    #[must_use]
    pub fn report_miss(self, request: &[u8]) -> CallbackReply {
        self.call(request, self.report_miss)
    }

    fn call(self, request: &[u8], callback: Callback) -> CallbackReply {
        let ptr = if request.is_empty() {
            std::ptr::null()
        } else {
            request.as_ptr()
        };
        let mut reply = Reply {
            ptr: std::ptr::null(),
            len: 0,
        };
        let status = callback(
            std::ptr::with_exposed_provenance_mut(self.state_addr),
            ptr,
            request.len(),
            &raw mut reply,
        );
        if reply.len != 0 && reply.ptr.is_null() {
            return CallbackReply::Error;
        }
        let payload = copy_reply(&reply);
        match status {
            0 => CallbackReply::Ok(payload),
            1 => CallbackReply::Refuse(payload),
            _ => CallbackReply::Error,
        }
    }
}

fn copy_reply(reply: &Reply) -> Vec<u8> {
    if reply.len == 0 {
        return Vec::new();
    }
    // SAFETY: D24 guarantees `reply.ptr` points to `reply.len` live bytes until the next callback call.
    unsafe { std::slice::from_raw_parts(reply.ptr, reply.len).to_vec() }
}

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
        let sysroot = platform::host::pin_directory();
        args.push("--sysroot".to_owned());
        args.push(sysroot.to_string_lossy().into_owned());
    }
}

fn collect_argv(argc: c_int, arguments: *const *const c_char) -> Option<Vec<String>> {
    if argc < 2 || arguments.is_null() {
        return None;
    }
    let count = usize::try_from(argc).ok()?;
    let mut strings = Vec::with_capacity(count);
    for index in 0..count {
        // SAFETY: `argc` bounds the pointer array and each element is a valid nul-terminated string.
        let raw = unsafe { *arguments.add(index) };
        if raw.is_null() {
            return None;
        }
        // SAFETY: `raw` is a non-null nul-terminated C string from `argv`.
        let text = unsafe { CStr::from_ptr(raw) };
        let utf8 = std::str::from_utf8(text.to_bytes()).ok()?;
        strings.push(utf8.to_owned());
    }
    Some(strings)
}

/// The entry called by the role loader (D24).
///
/// # Safety
///
/// `arguments` must point to `argc` valid nul-terminated strings; the context address in `argv[1]`
/// must point to an aligned live `EntryContext`, and `callbacks` in that context must be valid for the call.
#[unsafe(no_mangle)]
pub unsafe extern "C" fn crabinary_adapter_v1(
    argc: c_int,
    arguments: *const *const c_char,
    _report_fd: c_int,
) -> c_int {
    let Some(mut strings) = collect_argv(argc, arguments) else {
        return 101;
    };
    let Some(address) = parse_context(&strings[1]) else {
        return 101;
    };
    // SAFETY: the address was checked non-zero and aligned; D24 requires the role to pass a live `EntryContext`.
    let context = unsafe { &*std::ptr::with_exposed_provenance::<EntryContext>(address) };
    if context.callbacks.is_null() || !context.options.is_null() {
        return 101;
    }
    let Some(kind) = crate::backend::BackendKind::from_lane_byte(context.lane) else {
        return 101;
    };
    // SAFETY: the caller owns the non-null, aligned callback table for the duration of this call.
    let table = unsafe { &*context.callbacks };
    let Some(host) = HostCallbacks::from_table(table) else {
        return 101;
    };
    let forced = std::env::var_os("CRABINARY_FORCE_LANE").is_some_and(|val| !val.is_empty());
    strings.remove(1);
    append_sysroot(&mut strings);
    run_driver(kind, host, &strings, forced)
}

fn run_driver(
    kind: crate::backend::BackendKind,
    host: HostCallbacks,
    compiler_args: &[String],
    forced: bool,
) -> c_int {
    let mut aborted = false;
    let result = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
        rustc_driver::catch_with_exit_code(|| {
            let mut callbacks = crate::backend::AdapterCallbacks::with_host(
                kind,
                host,
                compiler_args.to_vec(),
                forced,
            );
            rustc_driver::compiler_entrypoint(compiler_args, &mut callbacks);
            aborted = callbacks.aborted();
        })
    }));
    match result {
        Ok(_) if aborted => 1,
        Ok(code) if code == ExitCode::SUCCESS => 0,
        Ok(_) => 1,
        Err(_) => 101,
    }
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
        let address = std::ptr::from_ref(context).addr();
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
        // SAFETY: pointers refer to live, nul-terminated C strings and malformed context forms are rejected before dereferencing.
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
            callbacks: &raw const callbacks,
            options: std::ptr::null(),
            lane: 0,
        };
        let address = std::ptr::from_ref(&context).addr();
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
