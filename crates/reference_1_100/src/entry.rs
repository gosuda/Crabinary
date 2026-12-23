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
    let mut compiler_args = Vec::with_capacity(strings.len() - 1);
    compiler_args.push(strings[0].clone());
    compiler_args.extend(strings.iter().skip(2).cloned());
    append_sysroot(&mut compiler_args);
    let result = std::panic::catch_unwind(|| {
        rustc_driver::catch_with_exit_code(|| {
            let mut callbacks = crate::backend::AdapterCallbacks::new(kind, callback_table);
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
}

/// The entry context placed in memory by the role.
#[repr(C)]
pub struct EntryContext {
    callbacks: *const CallbackTable,
    options: *const core::ffi::c_void,
    lane: u8,
}
