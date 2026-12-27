#![expect(
    unsafe_code,
    reason = "adapter loader loads the verified native library under D24"
)]
//! Loading the embedded compiler adapter into a role process and dispatching FFI callbacks (D24, D51).

use std::ffi::{CString, OsString, c_char, c_int, c_void};
#[cfg(unix)]
use std::fs;
use std::fs::File;
use std::io::{Read as _, Seek as _, SeekFrom, Write as _};
#[cfg(unix)]
use std::os::fd::AsRawFd as _;
use std::path::Path;
use std::sync::atomic::{AtomicU64, Ordering};

use super::abi::{CallbackOutcome, CallbackTable, Reply, RoleCallbacks};
pub use super::adapter_io::{AdapterDamageKind, LoadError, write_descriptor};
use super::adapter_io::{digest_of, read_file, verified_adapter};

static STDERR_NONCE: AtomicU64 = AtomicU64::new(0);

/// The entry context of the adapter.
#[repr(C)]
pub struct EntryContext {
    /// The callback table, never null.
    pub callbacks: *const CallbackTable,
    /// The options pointer, null before S3.
    pub options: *const c_void,
    /// 0 for `ProductCode`, 1 for `ReferenceCode`.
    pub lane: u8,
}

type Entry = unsafe extern "C" fn(c_int, *const *const c_char, c_int) -> c_int;

/// A loaded adapter entry.
pub struct Adapter {
    entry: Entry,
}

#[cfg(unix)]
fn cstring(path: &Path) -> Result<CString, LoadError> {
    CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| LoadError::StoreWriteFailed(path.to_path_buf()))
}

fn open_driver() -> Result<(), LoadError> {
    let path = platform::readiness::pinned_driver(&platform::host::pin_directory())
        .ok_or(LoadError::AdapterDamaged(AdapterDamageKind::Load))?;
    load_driver(&path)
}

#[cfg(unix)]
fn load_driver(path: &Path) -> Result<(), LoadError> {
    let name = cstring(path)?;
    // SAFETY: the path is a nul-terminated absolute library path and dlopen has no Rust aliasing requirement.
    let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
    if handle.is_null() {
        return Err(LoadError::AdapterDamaged(AdapterDamageKind::Load));
    }
    Ok(())
}

#[cfg(unix)]
fn load_from_file(file: &File) -> Result<Entry, LoadError> {
    let path = platform::process::descriptor_path(file)
        .map_err(|_| LoadError::AdapterDamaged(AdapterDamageKind::Load))?;
    let name = cstring(&path)?;
    // SAFETY: the path is a valid nul-terminated descriptor path and keeps the verified descriptor open.
    let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        return Err(LoadError::AdapterDamaged(AdapterDamageKind::Load));
    }
    let symbol = CString::new("crabinary_adapter_v1")
        .map_err(|_| LoadError::AdapterDamaged(AdapterDamageKind::Load))?;
    // SAFETY: the handle came from dlopen and the symbol name is a valid nul-terminated string.
    let pointer = unsafe { libc::dlsym(handle, symbol.as_ptr()) };
    if pointer.is_null() {
        return Err(LoadError::AdapterDamaged(AdapterDamageKind::Load));
    }
    // SAFETY: dlsym returned a pointer to the adapter entry with the documented C signature.
    Ok(unsafe { std::mem::transmute::<*mut c_void, Entry>(pointer) })
}

impl Adapter {
    /// Loads the adapter from `<store>/adapter/<digest>.<host extension>` or repairs it once.
    ///
    /// # Errors
    ///
    /// The pinned driver is missing, the adapter is damaged or the store cannot be written.
    pub fn load(store_root: Option<&Path>) -> Result<Adapter, LoadError> {
        open_driver()?;
        let root = store_root.ok_or(LoadError::StoreMissing)?;
        let path = root.join("adapter").join(format!(
            "{}{}",
            crate::ADAPTER_DIGEST,
            platform::artifact::DYNAMIC_LIBRARY_EXTENSION
        ));
        let file = verified_adapter(&path)?;
        let entry = load_from_file(&file)?;
        Ok(Adapter { entry })
    }

    /// Loads a coordinator-extracted adapter copy read-only without touching the store (D51).
    ///
    /// # Errors
    ///
    /// The pinned driver is missing, the copy cannot be read or its digest differs.
    pub fn load_copy(path: &Path) -> Result<Adapter, LoadError> {
        open_driver()?;
        if path.as_os_str().is_empty() {
            return Err(LoadError::AdapterDamaged(AdapterDamageKind::Load));
        }
        let (file, bytes) =
            read_file(path).map_err(|_| LoadError::AdapterDamaged(AdapterDamageKind::Load))?;
        if digest_of(&bytes) != crate::ADAPTER_DIGEST {
            return Err(LoadError::AdapterDamaged(AdapterDamageKind::Digest));
        }
        let entry = load_from_file(&file)?;
        Ok(Adapter { entry })
    }

    /// Calls the entry with the leading context argument directly after `argv[0]`.
    pub fn invoke(
        &self,
        args: &[OsString],
        lane: u8,
        callbacks: &CallbackTable,
        report_fd: c_int,
    ) -> c_int {
        let context = EntryContext {
            callbacks: std::ptr::from_ref(callbacks),
            options: std::ptr::null(),
            lane,
        };
        let context_text = format!(
            "--crabinary-context=0x{:016x}",
            std::ptr::from_ref(&context) as usize
        );
        let mut values: Vec<CString> = Vec::with_capacity(args.len() + 2);
        let program = args.first().cloned().unwrap_or_else(|| "crab".into());
        values.push(CString::new(program.as_encoded_bytes()).unwrap_or_default());
        values.push(CString::new(context_text).unwrap_or_default());
        for arg in args.iter().skip(1) {
            values.push(CString::new(arg.as_encoded_bytes()).unwrap_or_default());
        }
        let mut pointers: Vec<*const c_char> = values.iter().map(|value| value.as_ptr()).collect();
        pointers.push(std::ptr::null());
        let Ok(argument_count) = c_int::try_from(values.len()) else {
            return 101;
        };
        // SAFETY: pointers reference nul-terminated strings held in `values` and the context lives through the call.
        unsafe { (self.entry)(argument_count, pointers.as_ptr(), report_fd) }
    }
}

#[cfg(unix)]
pub(super) fn write_chunk(fd: c_int, rest: &[u8]) -> std::io::Result<usize> {
    // SAFETY: `rest` points to `rest.len()` initialized bytes for the duration of the syscall.
    let rc = unsafe { libc::write(fd, rest.as_ptr().cast(), rest.len()) };
    if rc < 0 {
        let err = std::io::Error::last_os_error();
        if err.kind() == std::io::ErrorKind::Interrupted {
            return Ok(0);
        }
        return Err(err);
    }
    let step = usize::try_from(rc).unwrap_or(0);
    if step == 0 {
        return Err(std::io::Error::new(
            std::io::ErrorKind::WriteZero,
            "descriptor write returned zero",
        ));
    }
    Ok(step)
}

pub(super) fn invoke_capturing_stderr(
    adapter: &Adapter,
    args: &[OsString],
    lane: u8,
    table: &CallbackTable,
    report_fd: c_int,
) -> (c_int, Vec<u8>) {
    let Some((mut capture_file, saved_fd)) = redirect_stderr() else {
        return (adapter.invoke(args, lane, table, report_fd), Vec::new());
    };
    let code = adapter.invoke(args, lane, table, report_fd);
    let _ = std::io::stderr().flush();
    restore_stderr(saved_fd);
    let mut captured = Vec::new();
    if capture_file.seek(SeekFrom::Start(0)).is_ok() {
        let _ = capture_file.read_to_end(&mut captured);
    }
    (code, captured)
}

#[cfg(unix)]
fn try_open_private_temp(path: &Path) -> Option<File> {
    let file = File::options()
        .read(true)
        .write(true)
        .create_new(true)
        .open(path)
        .ok()?;
    // SAFETY: `file` is an open owned file descriptor; tightening its mode to 0600 has no aliasing risk.
    unsafe {
        libc::fchmod(file.as_raw_fd(), 0o600);
    }
    let _ = fs::remove_file(path);
    Some(file)
}

fn create_private_temp_file(root: &Path) -> Option<File> {
    let pid = platform::process::current_process_id();
    for _ in 0..64 {
        let seq = STDERR_NONCE.fetch_add(1, Ordering::Relaxed);
        let path = root.join(format!(".crab-stderr-{pid}-{seq}.tmp"));
        if let Some(file) = try_open_private_temp(&path) {
            return Some(file);
        }
    }
    None
}

#[cfg(unix)]
fn redirect_stderr() -> Option<(File, c_int)> {
    let root = platform::fs::temporary_root().ok()?;
    let file = create_private_temp_file(&root)?;
    // SAFETY: duplicating STDERR_FILENO returns a new descriptor or -1 on error.
    let saved = unsafe { libc::dup(libc::STDERR_FILENO) };
    if saved < 0 {
        return None;
    }
    // SAFETY: `file` is open and `STDERR_FILENO` is redirected to `file.as_raw_fd()`.
    let rc = unsafe { libc::dup2(file.as_raw_fd(), libc::STDERR_FILENO) };
    if rc < 0 {
        // SAFETY: `saved` is a valid duplicated descriptor that must be closed on failure.
        unsafe {
            libc::close(saved);
        }
        return None;
    }
    Some((file, saved))
}

#[cfg(unix)]
fn restore_stderr(saved_fd: c_int) {
    // SAFETY: `saved_fd` came from `libc::dup(STDERR_FILENO)` and is restored and closed once.
    unsafe {
        libc::dup2(saved_fd, libc::STDERR_FILENO);
        libc::close(saved_fd);
    }
}

pub(super) fn dispatch<S: RoleCallbacks>(
    state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
    is_generate: bool,
    handler: fn(&mut S, &[u8]) -> CallbackOutcome,
) -> c_int {
    if state.is_null() || reply.is_null() || (request_len > 0 && request.is_null()) {
        return 2;
    }
    // SAFETY: `state` was constructed from `&mut S` in `invoke_role` and callbacks are synchronous.
    let role = unsafe { &mut *(state.cast::<S>()) };
    let payload = if request_len == 0 {
        &[][..]
    } else {
        // SAFETY: `request` is non-null and valid for `request_len` bytes during the callback call.
        unsafe { std::slice::from_raw_parts(request, request_len) }
    };
    let caught = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| handler(role, payload)));
    match caught {
        Ok(outcome) => write_outcome(role, reply, outcome),
        Err(_) => handle_callback_panic(role, reply, is_generate),
    }
}

fn handle_callback_panic<S: RoleCallbacks>(
    role: &mut S,
    reply: *mut Reply,
    is_generate: bool,
) -> c_int {
    if is_generate {
        let _ = std::panic::catch_unwind(std::panic::AssertUnwindSafe(|| {
            role.on_generate_panic();
        }));
    }
    // SAFETY: `reply` was checked non-null and points to caller stack memory.
    unsafe {
        *reply = Reply {
            ptr: std::ptr::null(),
            len: 0,
        };
    }
    2
}

fn write_outcome<S: RoleCallbacks>(
    role: &mut S,
    reply: *mut Reply,
    outcome: CallbackOutcome,
) -> c_int {
    let (status, bytes) = match outcome {
        CallbackOutcome::Ok(bytes) => (0, bytes),
        CallbackOutcome::Refuse(bytes) => (1, bytes),
        CallbackOutcome::Error => (2, Vec::new()),
    };
    let (ptr, len) = role.set_reply(bytes);
    // SAFETY: `reply` was checked non-null and points to caller stack memory.
    unsafe {
        *reply = Reply { ptr, len };
    }
    status
}

#[cfg(windows)]
#[link(name = "kernel32")]
unsafe extern "system" {
    fn GetStdHandle(kind: u32) -> *mut c_void;
    fn SetStdHandle(kind: u32, handle: *mut c_void) -> i32;
    fn LoadLibraryExW(name: *const u16, file: *mut c_void, flags: u32) -> *mut c_void;
    fn GetProcAddress(module: *mut c_void, name: *const c_char) -> *mut c_void;
    fn GetFinalPathNameByHandleW(file: *mut c_void, path: *mut u16, size: u32, flags: u32) -> u32;
}

#[cfg(windows)]
fn load_driver(path: &Path) -> Result<(), LoadError> {
    const LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR: u32 = 0x100;
    let file = File::open(path).map_err(|_| LoadError::AdapterDamaged(AdapterDamageKind::Load))?;
    load_library(&file, LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR).map(|_| ())
}

#[cfg(windows)]
fn load_library(file: &File, extra_flags: u32) -> Result<*mut c_void, LoadError> {
    use std::os::windows::io::AsRawHandle as _;

    const LOAD_LIBRARY_SEARCH_SYSTEM32: u32 = 0x800;
    const CAPACITY: u32 = 32768;
    let mut path = vec![0_u16; CAPACITY as usize];
    let handle = file.as_raw_handle();
    // SAFETY: the handle stays open and the buffer holds CAPACITY wide units.
    let len = unsafe { GetFinalPathNameByHandleW(handle, path.as_mut_ptr(), CAPACITY, 0) };
    if len == 0 || len >= CAPACITY {
        return Err(LoadError::AdapterDamaged(AdapterDamageKind::Load));
    }
    let flags = LOAD_LIBRARY_SEARCH_SYSTEM32 | extra_flags;
    // SAFETY: the resolved path is NUL-terminated. The driver comes from the pin and the
    // verified adapter handle denies writes and deletion until the image is mapped.
    let module = unsafe { LoadLibraryExW(path.as_ptr(), std::ptr::null_mut(), flags) };
    if module.is_null() {
        return Err(LoadError::AdapterDamaged(AdapterDamageKind::Load));
    }
    Ok(module)
}

#[cfg(windows)]
fn load_from_file(file: &File) -> Result<Entry, LoadError> {
    let module = load_library(file, 0)?;
    // SAFETY: the module remains loaded for the role lifetime and the export name is terminated.
    let pointer = unsafe { GetProcAddress(module, c"crabinary_adapter_v1".as_ptr()) };
    if pointer.is_null() {
        return Err(LoadError::AdapterDamaged(AdapterDamageKind::Load));
    }
    // SAFETY: the digest-verified adapter exports this symbol with the D24 C entry signature.
    Ok(unsafe { std::mem::transmute::<*mut c_void, Entry>(pointer) })
}

#[cfg(windows)]
const STD_ERROR_HANDLE: u32 = (-12_i32).cast_unsigned();

#[cfg(windows)]
fn try_open_private_temp(path: &Path) -> Option<File> {
    platform::fs::temporary_capture(path).ok()
}

#[cfg(windows)]
fn redirect_stderr() -> Option<(File, *mut c_void)> {
    use std::os::windows::io::AsRawHandle as _;

    let file = create_private_temp_file(&platform::fs::temporary_root().ok()?)?;
    // SAFETY: the compiler role owns process stderr until the adapter returns.
    let saved = unsafe { GetStdHandle(STD_ERROR_HANDLE) };
    if saved.is_null() || saved.addr() == usize::MAX {
        return None;
    }
    // SAFETY: the capture file stays alive until the saved handle is restored.
    let ok = unsafe { SetStdHandle(STD_ERROR_HANDLE, file.as_raw_handle()) };
    (ok != 0).then_some((file, saved))
}

#[cfg(windows)]
fn restore_stderr(saved: *mut c_void) {
    // SAFETY: redirect_stderr retained the original process handle without closing it.
    unsafe { SetStdHandle(STD_ERROR_HANDLE, saved) };
}
