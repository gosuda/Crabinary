//! Compiler role loading and execution.

mod abi;

#[cfg(unix)]
pub mod loader;
#[cfg(not(unix))]
#[path = "role/loader_unsupported.rs"]
pub mod loader;

use std::ffi::{OsString, c_int, c_void};
use std::io::Write as _;
use std::path::{Path, PathBuf};

use abi::{CallbackTable, Reply};
use loader::Adapter;

extern "C" fn verify(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

extern "C" fn generate(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

extern "C" fn read_instance(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

extern "C" fn publish_instance(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

extern "C" fn report_miss(
    _state: *mut c_void,
    _request: *const u8,
    _request_len: usize,
    _reply: *mut Reply,
) -> c_int {
    1
}

fn chosen_lane() -> u8 {
    if std::env::var_os("CRABINARY_RESTART").is_some_and(|value| !value.is_empty()) {
        return 1;
    }
    match std::env::var("CRABINARY_FORCE_LANE").as_deref() {
        Ok("ReferenceCode") => 1,
        _ => 0,
    }
}

fn pin_rustc() -> Option<PathBuf> {
    Some(platform::artifact::toolchain_executable(
        &platform::host::pin_in(platform::host::rustup_home()?),
        "rustc",
    ))
}

fn version_text() -> Option<String> {
    let output = std::process::Command::new(pin_rustc()?)
        .arg("-vV")
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn request_policy() -> Option<String> {
    match std::env::var("CRABINARY_REQUEST_POLICY") {
        Ok(value) if !value.is_empty() => Some(value),
        _ => {
            let authority = platform::fs::authority_directory();
            crate::policy::compute(authority.as_deref(), &[]).ok()
        }
    }
}

fn print_version() -> Option<u8> {
    let text = version_text()?;
    let policy = request_policy()?;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(text.as_bytes()).ok()?;
    if !text.ends_with('\n') {
        stdout.write_all(b"\n").ok()?;
    }
    writeln!(stdout, "crabinary-policy: {policy}").ok()?;
    stdout.flush().ok()?;
    Some(0)
}

fn version_status(args: &[OsString]) -> Option<u8> {
    if args.len() == 1 && args[0].as_os_str() == std::ffi::OsStr::new("-vV") {
        return print_version();
    }
    None
}

fn needs_reexec() -> bool {
    let has_reexec =
        std::env::var_os("CRABINARY_TLS_REEXEC").as_deref() == Some(std::ffi::OsStr::new("1"));
    platform::process::glibc_optional_static_tls_reexec_required() && !has_reexec
}

fn reexec(args: &[OsString]) -> u8 {
    let Ok(exe) = platform::process::current_executable() else {
        return 101;
    };
    let mut command = std::process::Command::new(&exe);
    command.args(args).env("CRABINARY_TLS_REEXEC", "1");
    platform::process::configure_glibc_optional_static_tls(&mut command);
    let status = command.status();
    match status {
        Ok(status) => match status.code() {
            Some(code) => u8::try_from(code).unwrap_or(101),
            None => 101,
        },
        Err(_) => 101,
    }
}

fn load_adapter(store_root: Option<&Path>) -> Result<Adapter, u8> {
    match Adapter::load(store_root) {
        Ok(adapter) => Ok(adapter),
        Err(error) => {
            eprintln!("crab: AdapterDamaged: {error}: check the pinned toolchain and store");
            Err(101)
        }
    }
}

/// Runs the compiler role for `args` and returns its exit status.
pub fn run(args: &[OsString]) -> u8 {
    if let Some(status) = version_status(args) {
        return status;
    }
    if needs_reexec() {
        return reexec(args);
    }
    if crate::GENERATOR_VERSION.is_empty() {
        eprintln!("crab: EffectFailed: empty generator stage version: rebuild the workspace");
        return 101;
    }
    let store_root = platform::fs::store_directory();
    let adapter = match load_adapter(store_root.as_deref()) {
        Ok(adapter) => adapter,
        Err(status) => return status,
    };
    let mut state = 0u8;
    let table = CallbackTable {
        state: std::ptr::addr_of_mut!(state).cast(),
        verify,
        generate,
        read_instance,
        publish_instance,
        report_miss,
    };
    let report_fd = std::env::var("CRABINARY_REPORT_FD")
        .ok()
        .and_then(|value| value.parse::<c_int>().ok())
        .unwrap_or(-1);
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push(
        platform::process::current_executable()
            .ok()
            .and_then(|path| path.file_name().map(std::ffi::OsStr::to_os_string))
            .unwrap_or_default(),
    );
    full_args.extend(args.iter().cloned());
    let code = adapter.invoke(&full_args, chosen_lane(), &table, report_fd);
    u8::try_from(code).unwrap_or(101)
}
