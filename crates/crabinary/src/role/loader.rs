#![expect(unsafe_code, reason = "adapter loader uses dlopen and dlsym under D24")]
//! Loading the embedded compiler adapter into a role process (D24, D51).

use std::ffi::{CString, c_char, c_int, c_void};
use std::fs::{self, File};
use std::io::{Read as _, Write as _};
use std::os::fd::AsRawFd as _;
use std::path::{Path, PathBuf};

use receipt::digest::Digest;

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

/// Returns the borrowed request bytes for a callback, if present.
pub fn request_bytes<'a>(ptr: *const u8, len: usize) -> Option<&'a [u8]> {
    if len == 0 {
        return Some(&[]);
    }
    if ptr.is_null() {
        return None;
    }
    // SAFETY: the adapter provides `ptr` as valid for `len` reads for the
    // duration of the callback that received it, and the non-null pointer
    // has `u8` alignment, so it can be borrowed as a byte slice.
    Some(unsafe { std::slice::from_raw_parts(ptr, len) })
}

/// Writes the borrowed reply bytes into `reply`.
pub fn set_reply(reply: *mut Reply, bytes: &[u8]) {
    if reply.is_null() {
        return;
    }
    // SAFETY: the adapter provides `reply` as valid for writes for the
    // duration of the callback that received it, so assigning its fields
    // through the non-null pointer is sound while `bytes` remains borrowed.
    unsafe {
        (*reply).ptr = bytes.as_ptr();
        (*reply).len = bytes.len();
    }
}

/// Writes all of `bytes` to `fd`, retrying after interruption.
///
/// Returns `false` if `fd` is negative or if writing fails.
pub fn write_descriptor(fd: c_int, bytes: &[u8]) -> bool {
    if fd < 0 {
        return false;
    }
    let mut remaining = bytes;
    while !remaining.is_empty() {
        let ptr = remaining.as_ptr().cast::<c_void>();
        let len = remaining.len();
        // SAFETY: ptr is valid for len readable bytes and fd was checked non-negative.
        let written = unsafe { libc::write(fd, ptr, len) };
        let interrupted =
            written < 0 && std::io::Error::last_os_error().raw_os_error() == Some(libc::EINTR);
        if interrupted {
            continue;
        }
        if written < 0 {
            return false;
        }
        let Ok(written) = usize::try_from(written) else {
            return false;
        };
        if written == 0 || written > remaining.len() {
            return false;
        }
        remaining = &remaining[written..];
    }
    true
}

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

/// Why the adapter could not be loaded.
#[derive(Debug)]
pub enum LoadError {
    /// The pinned `librustc_driver` library is absent or cannot load.
    AdapterDamaged,
    /// A store path could not be written.
    StoreWriteFailed(PathBuf),
    /// The store directory could not be resolved.
    StoreMissing,
}

impl std::fmt::Display for LoadError {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            LoadError::AdapterDamaged => formatter.write_str("adapter digest or load failure"),
            LoadError::StoreWriteFailed(path) => {
                write!(formatter, "store write failed: {}", path.display())
            }
            LoadError::StoreMissing => formatter.write_str("store directory is unavailable"),
        }
    }
}

impl std::error::Error for LoadError {}

type Entry = unsafe extern "C" fn(c_int, *const *const c_char, c_int) -> c_int;

/// A loaded adapter entry.
pub struct Adapter {
    entry: Entry,
}

fn pin_directory() -> PathBuf {
    let rustup = std::env::var_os("RUSTUP_HOME").map_or_else(
        || PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(".rustup"),
        PathBuf::from,
    );
    rustup.join("toolchains/1.100.1-x86_64-unknown-linux-gnu")
}

fn driver_library() -> Option<PathBuf> {
    let directory = pin_directory().join("lib");
    let entries = fs::read_dir(directory).ok()?;
    entries.flatten().map(|entry| entry.path()).find(|path| {
        path.file_name().is_some_and(|name| {
            let name = name.to_string_lossy();
            name.starts_with("librustc_driver-") && name.ends_with(".so") && path.is_file()
        })
    })
}

fn cstring(path: &Path) -> Result<CString, LoadError> {
    CString::new(path.as_os_str().as_encoded_bytes())
        .map_err(|_| LoadError::StoreWriteFailed(path.to_path_buf()))
}

fn open_driver() -> Result<(), LoadError> {
    let path = driver_library().ok_or(LoadError::AdapterDamaged)?;
    let name = cstring(&path)?;
    // SAFETY: the path is a nul-terminated absolute library path and dlopen has no Rust aliasing requirement.
    let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_GLOBAL) };
    if handle.is_null() {
        return Err(LoadError::AdapterDamaged);
    }
    Ok(())
}

fn digest_of(bytes: &[u8]) -> String {
    Digest::of(bytes).to_hex()
}

fn write_replacement(path: &Path, bytes: &[u8]) -> Result<(), LoadError> {
    let parent = path
        .parent()
        .ok_or_else(|| LoadError::StoreWriteFailed(path.into()))?;
    fs::create_dir_all(parent).map_err(|_| LoadError::StoreWriteFailed(parent.into()))?;
    let temp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name()
            .and_then(|name| name.to_str())
            .unwrap_or("adapter"),
        std::process::id()
    ));
    let result = (|| -> std::io::Result<()> {
        let mut file = File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
        return Err(LoadError::StoreWriteFailed(path.into()));
    }
    Ok(())
}

fn read_file(path: &Path) -> std::io::Result<(File, Vec<u8>)> {
    let mut file = File::open(path)?;
    let mut bytes = Vec::new();
    file.read_to_end(&mut bytes)?;
    Ok((file, bytes))
}

fn open_adapter(path: &Path) -> Result<(File, Vec<u8>), LoadError> {
    match read_file(path) {
        Ok(result) => Ok(result),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            write_replacement(path, crate::ADAPTER_BYTES)?;
            read_file(path).map_err(|_| LoadError::StoreWriteFailed(path.into()))
        }
        Err(_) => Err(LoadError::StoreWriteFailed(path.into())),
    }
}

fn verify_and_load(path: &Path) -> Result<Entry, LoadError> {
    let (file, bytes) = open_adapter(path)?;
    if digest_of(&bytes) != crate::ADAPTER_DIGEST {
        drop(file);
        write_replacement(path, crate::ADAPTER_BYTES)?;
        let (file, bytes) =
            read_file(path).map_err(|_| LoadError::StoreWriteFailed(path.into()))?;
        if digest_of(&bytes) != crate::ADAPTER_DIGEST {
            drop(file);
            return Err(LoadError::AdapterDamaged);
        }
        return load_from_file(&file);
    }
    load_from_file(&file)
}

fn load_from_file(file: &File) -> Result<Entry, LoadError> {
    let fd = file.as_raw_fd();
    let path = format!("/proc/self/fd/{fd}");
    let name = CString::new(path).map_err(|_| LoadError::AdapterDamaged)?;
    // SAFETY: the path is a valid nul-terminated procfs descriptor path and keeps the verified descriptor open.
    let handle = unsafe { libc::dlopen(name.as_ptr(), libc::RTLD_NOW | libc::RTLD_LOCAL) };
    if handle.is_null() {
        return Err(LoadError::AdapterDamaged);
    }
    let symbol = CString::new("crabinary_adapter_v1").map_err(|_| LoadError::AdapterDamaged)?;
    // SAFETY: the handle came from dlopen and the symbol name is a valid nul-terminated string.
    let pointer = unsafe { libc::dlsym(handle, symbol.as_ptr()) };
    if pointer.is_null() {
        return Err(LoadError::AdapterDamaged);
    }
    // SAFETY: dlsym returned a pointer to the adapter entry with the documented C signature.
    Ok(unsafe { std::mem::transmute::<*mut c_void, Entry>(pointer) })
}

impl Adapter {
    /// Loads the adapter from `<store>/adapter/<digest>.so` or repairs it once.
    ///
    /// # Errors
    ///
    /// The pinned driver is missing, the adapter is damaged or the store cannot be written.
    pub fn load(store_root: Option<&Path>) -> Result<Adapter, LoadError> {
        open_driver()?;
        let root = store_root.ok_or(LoadError::StoreMissing)?;
        let path = root
            .join("adapter")
            .join(format!("{}.so", crate::ADAPTER_DIGEST));
        let entry = verify_and_load(&path)?;
        Ok(Adapter { entry })
    }

    /// Calls the entry with the leading context argument directly after `argv[0]`.
    pub fn invoke(
        &self,
        args: &[std::ffi::OsString],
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
