//! Compiler-role callbacks for the adapter (D24, D51).

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};

use instance::body::Body;
use instance::key::{OptLevel, Options};
use instance::record::RawInstance;
use instance::verify::verify;
use receipt::capability::Capability;
use receipt::digest::Digest;

use super::loader::{Reply, request_bytes, set_reply};

/// The mutable state of one compiler-role process.
pub(crate) struct RoleState {
    pub(crate) allowed: BTreeSet<Capability>,
    pub(crate) miss: Option<Capability>,
    pub(crate) error: Option<String>,
    pub(crate) sources: Vec<(PathBuf, Digest)>,
    pub(crate) reply: Vec<u8>,
}

/// The adapter's observable outcome after one entry call.
pub(crate) struct Outcome {
    pub(crate) miss: Option<(Capability, Vec<(PathBuf, Digest)>)>,
    pub(crate) error: Option<String>,
}

static STATE: LazyLock<Mutex<Option<RoleState>>> = LazyLock::new(|| Mutex::new(None));

fn state() -> &'static Mutex<Option<RoleState>> {
    &STATE
}

fn lock() -> std::sync::MutexGuard<'static, Option<RoleState>> {
    state().lock().unwrap_or_else(PoisonError::into_inner)
}

/// Installs the state of one role invocation.
pub(crate) fn install(state_value: RoleState) {
    *lock() = Some(state_value);
}

/// Takes the miss or error recorded during the adapter call.
pub(crate) fn outcome() -> Outcome {
    let guard = lock();
    let Some(state_value) = guard.as_ref() else {
        return Outcome {
            miss: None,
            error: Some("role state is unavailable".to_owned()),
        };
    };
    Outcome {
        miss: state_value
            .miss
            .clone()
            .map(|capability| (capability, state_value.sources.clone())),
        error: state_value.error.clone(),
    }
}

fn catch(body: impl FnOnce() -> i32) -> i32 {
    std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)).unwrap_or(2)
}

fn respond(reply: *mut Reply, bytes: Vec<u8>) -> i32 {
    let mut guard = lock();
    let Some(state_value) = guard.as_mut() else {
        return 2;
    };
    state_value.reply = bytes;
    set_reply(reply, &state_value.reply);
    0
}

fn set_error(message: String) {
    if let Some(state_value) = lock().as_mut() {
        state_value.error = Some(message);
    }
}

fn set_miss(capability: Capability, body: &Body) {
    let mut guard = lock();
    let Some(state_value) = guard.as_mut() else {
        return;
    };
    state_value.miss = Some(capability);
    state_value.sources = sources_of(body);
}

fn sources_of(body: &Body) -> Vec<(PathBuf, Digest)> {
    sources_of_files(&body.files)
}

fn sources_of_files(files: &[String]) -> Vec<(PathBuf, Digest)> {
    let cwd = std::env::current_dir().unwrap_or_default();
    let mut sources = Vec::new();
    for file in files {
        let path = PathBuf::from(file);
        let path = if path.is_absolute() {
            path
        } else {
            cwd.join(path)
        };
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        sources.push((path, Digest::of(&bytes)));
    }
    sources.sort();
    sources.dedup();
    sources
}

fn parse_capability(text: &str) -> Option<Capability> {
    text.parse::<Capability>().ok()
}

fn parse_miss(bytes: &[u8]) -> Option<(Capability, Vec<String>)> {
    let mut at = 0;
    let capability = parse_capability(std::str::from_utf8(take_bytes(bytes, &mut at)?).ok()?)?;
    let count = usize::try_from(take_u32(bytes, &mut at)?).ok()?;
    let sources = parse_sources(bytes, &mut at, count)?;
    Some((capability, sources))
}

fn parse_sources(bytes: &[u8], at: &mut usize, count: usize) -> Option<Vec<String>> {
    let mut sources = Vec::with_capacity(count.min(1 << 16));
    for _ in 0..count {
        let source = std::str::from_utf8(take_bytes(bytes, at)?).ok()?;
        sources.push(source.to_owned());
    }
    Some(sources)
}

struct GenerateRequest<'a> {
    options: Options,
    required: Vec<Capability>,
    raw: &'a [u8],
}

fn take_u32(bytes: &[u8], at: &mut usize) -> Option<u32> {
    let end = at.checked_add(4)?;
    let value = u32::from_le_bytes(bytes.get(*at..end)?.try_into().ok()?);
    *at = end;
    Some(value)
}

fn take_bytes<'a>(bytes: &'a [u8], at: &mut usize) -> Option<&'a [u8]> {
    let len = usize::try_from(take_u32(bytes, at)?).ok()?;
    let end = (*at).checked_add(len)?;
    let slice = bytes.get(*at..end)?;
    *at = end;
    Some(slice)
}

fn parse_options(bytes: &[u8]) -> Option<Options> {
    if bytes.len() < 4 {
        return None;
    }
    let opt_level = match bytes[0] {
        0 => OptLevel::None,
        1 => OptLevel::Speed,
        _ => return None,
    };
    Some(Options {
        opt_level,
        debug_lines: bytes[1] != 0,
        enable_verifier: bytes[2] != 0,
        regalloc_checker: bytes[3] != 0,
    })
}

fn parse_capabilities(bytes: &[u8], at: &mut usize, count: usize) -> Option<Vec<Capability>> {
    let mut required = Vec::with_capacity(count.min(1 << 16));
    for _ in 0..count {
        let len = usize::try_from(take_u32(bytes, at)?).ok()?;
        let end = (*at).checked_add(len)?;
        let capability = parse_capability(std::str::from_utf8(bytes.get(*at..end)?).ok()?)?;
        required.push(capability);
        *at = end;
    }
    Some(required)
}

fn parse_generate(bytes: &[u8]) -> Option<GenerateRequest<'_>> {
    let options = parse_options(bytes)?;
    let mut at = 4;
    let count = usize::try_from(take_u32(bytes, &mut at)?).ok()?;
    let required = parse_capabilities(bytes, &mut at, count)?;
    Some(GenerateRequest {
        options,
        required,
        raw: bytes.get(at..)?,
    })
}

fn missing_capability(required: &[Capability]) -> Option<Capability> {
    let guard = lock();
    let state_value = guard.as_ref()?;
    required
        .iter()
        .find(|capability| !state_value.allowed.contains(*capability))
        .cloned()
}

fn verify_request(bytes: &[u8]) -> Result<(), String> {
    let raw = RawInstance::decode(bytes).map_err(|error| error.to_string())?;
    let pin = raw.pin;
    verify(raw, &pin)
        .map(|_| ())
        .map_err(|error| error.to_string())
}

fn generate_request(bytes: &[u8]) -> Result<Vec<u8>, i32> {
    let request = parse_generate(bytes).ok_or(2)?;
    let raw = RawInstance::decode(request.raw).map_err(|error| {
        set_error(error.to_string());
        2
    })?;
    let pin = raw.pin;
    let raw_body = raw.body.clone();
    let (body, abis) = verify(raw, &pin).map_err(|error| {
        set_error(error.to_string());
        2
    })?;
    if let Some(capability) = missing_capability(&request.required) {
        set_miss(capability, &raw_body);
        return Err(1);
    }
    match generate::generate(body, abis, request.options) {
        Ok(record) => record.emit().map_err(|_| 2),
        Err(capability) => {
            set_miss(capability, &raw_body);
            Err(1)
        }
    }
}

pub(crate) extern "C" fn verify_callback(
    _state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> i32 {
    catch(|| {
        let Some(bytes) = request_bytes(request, request_len) else {
            set_error("invalid verification request".to_owned());
            return 2;
        };
        if let Err(error) = verify_request(bytes) {
            set_error(error);
            return 2;
        }
        respond(reply, Vec::new())
    })
}

pub(crate) extern "C" fn generate_callback(
    _state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> i32 {
    catch(|| {
        let Some(bytes) = request_bytes(request, request_len) else {
            set_error("invalid generation request".to_owned());
            return 2;
        };
        match generate_request(bytes) {
            Ok(object) => respond(reply, object),
            Err(code) => code,
        }
    })
}

pub(crate) extern "C" fn read_instance_callback(
    _state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> i32 {
    catch(|| {
        let Some(text) =
            request_bytes(request, request_len).and_then(|bytes| std::str::from_utf8(bytes).ok())
        else {
            return 2;
        };
        let Ok(digest) = Digest::from_hex(text) else {
            return 2;
        };
        let Some(store) = store::Store::resolved() else {
            return 1;
        };
        match store.read_instance(digest) {
            Ok(Some(bytes)) => respond(reply, bytes),
            Ok(None) => 1,
            Err(_) => 2,
        }
    })
}

pub(crate) extern "C" fn publish_instance_callback(
    _state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> i32 {
    catch(|| {
        let Some(bytes) = request_bytes(request, request_len) else {
            return 2;
        };
        if verify_request(bytes).is_err() {
            return 2;
        }
        respond(reply, Vec::new())
    })
}

pub(crate) extern "C" fn report_miss_callback(
    _state: *mut c_void,
    request: *const u8,
    request_len: usize,
    reply: *mut Reply,
) -> i32 {
    catch(|| {
        let Some(bytes) = request_bytes(request, request_len) else {
            return 2;
        };
        let Some((capability, sources)) = parse_miss(bytes) else {
            return 2;
        };
        let mut guard = lock();
        let Some(state_value) = guard.as_mut() else {
            return 2;
        };
        if state_value.allowed.contains(&capability) {
            drop(guard);
            return 1;
        }
        if state_value.miss.is_none() {
            state_value.miss = Some(capability);
            state_value.sources = sources_of_files(&sources);
        }
        drop(guard);
        respond(reply, Vec::new())
    })
}
