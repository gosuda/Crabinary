//! Compiler-role callbacks for the adapter (D24, D51).

mod wire;

use wire::{is_secret_path, parse_generate, parse_miss};

use std::collections::BTreeSet;
use std::ffi::c_void;
use std::path::PathBuf;
use std::sync::{LazyLock, Mutex, PoisonError};

use instance::body::Body;
use instance::record::RawInstance;
use instance::verify::verify;
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::Binding;

use super::loader::{Reply, request_bytes, set_reply};

/// The mutable state of one compiler-role process.
pub(crate) struct RoleState {
    pub(crate) allowed: BTreeSet<Capability>,
    pub(crate) miss: Option<Capability>,
    pub(crate) error: Option<String>,
    pub(crate) sources: Vec<(PathBuf, Digest)>,
    pub(crate) grants: Vec<(Capability, Binding)>,
    pub(crate) used: Vec<(Capability, Binding)>,
    pub(crate) crash: Option<CrashInfo>,
    pub(crate) pending: Option<Capability>,
    pub(crate) error_name: Option<&'static str>,
    pub(crate) reply: Vec<u8>,
}

/// Crash information recorded for one compiler-role invocation.
#[derive(Clone)]
pub(crate) struct CrashInfo {
    pub(crate) capability: Capability,
    pub(crate) stage: &'static str,
    pub(crate) grants: Vec<(Capability, Binding)>,
}

/// The adapter's observable outcome after one entry call.
pub(crate) struct Outcome {
    pub(crate) miss: Option<(Capability, Vec<(PathBuf, Digest)>)>,
    pub(crate) crash: Option<CrashInfo>,
    pub(crate) used: Vec<(Capability, Binding)>,
    pub(crate) error: Option<String>,
    pub(crate) error_name: Option<&'static str>,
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
            crash: None,
            used: Vec::new(),
            error: Some("role state is unavailable".to_owned()),
            error_name: Some("EffectFailed"),
        };
    };
    Outcome {
        miss: state_value
            .miss
            .clone()
            .map(|capability| (capability, state_value.sources.clone())),
        crash: state_value.crash.clone(),
        used: state_value.used.clone(),
        error: state_value.error.clone(),
        error_name: state_value.error_name,
    }
}

fn catch_stage(stage: &'static str, fallback: &'static str, body: impl FnOnce() -> i32) -> i32 {
    if let Ok(code) = std::panic::catch_unwind(std::panic::AssertUnwindSafe(body)) {
        return code;
    }
    record_crash(stage, fallback);
    2
}

fn record_crash(stage: &'static str, fallback: &'static str) {
    let mut guard = lock();
    let Some(state_value) = guard.as_mut() else {
        return;
    };
    if state_value.crash.is_some() {
        return;
    }
    let Some(capability) = state_value
        .pending
        .clone()
        .or_else(|| fallback.parse::<Capability>().ok())
    else {
        state_value.error = Some("crash report missing capability".to_owned());
        state_value.error_name = Some("EffectFailed");
        return;
    };
    state_value.crash = Some(CrashInfo {
        capability,
        stage,
        grants: state_value.used.clone(),
    });
}

fn record_used(capability: Capability) {
    let mut guard = lock();
    let Some(state_value) = guard.as_mut() else {
        return;
    };
    if state_value
        .used
        .iter()
        .any(|(used_capability, _)| used_capability == &capability)
    {
        return;
    }
    let Some((_, binding)) = state_value
        .grants
        .iter()
        .find(|(grant_capability, _)| grant_capability == &capability)
    else {
        return;
    };
    let binding = binding.clone();
    state_value.used.push((capability, binding));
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
    set_error_name(message, "EffectFailed");
}

fn set_error_name(message: String, name: &'static str) {
    if let Some(state_value) = lock().as_mut() {
        state_value.error = Some(message);
        state_value.error_name = Some(name);
    }
}

fn set_miss(capability: Capability, body: &Body) {
    let mut guard = lock();
    let Some(state_value) = guard.as_mut() else {
        return;
    };
    if state_value.crash.is_some() {
        return;
    }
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
        if is_secret_path(&path) {
            continue;
        }
        let Ok(bytes) = std::fs::read(&path) else {
            continue;
        };
        sources.push((path, Digest::of(&bytes)));
    }
    sources.sort();
    sources.dedup();
    sources
}

fn set_pending(required: &[Capability]) {
    if let Some(state_value) = lock().as_mut() {
        state_value.pending = required.first().cloned();
    }
}

fn missing_capability(required: &[Capability]) -> Option<Capability> {
    let allowed = {
        let guard = lock();
        guard.as_ref()?.allowed.clone()
    };
    for capability in required {
        if allowed.contains(capability) {
            record_used(capability.clone());
        } else {
            return Some(capability.clone());
        }
    }
    None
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
    set_pending(&request.required);
    let raw = RawInstance::decode(request.raw).map_err(|error| {
        set_error_name(error.to_string(), "EffectFailed");
        2
    })?;
    let pin = raw.pin;
    let raw_body = raw.body.clone();
    let (body, abis) = verify(raw, &pin).map_err(|error| {
        set_error_name(error.to_string(), "VerifyFailed");
        2
    })?;
    if let Some(capability) = missing_capability(&request.required) {
        set_miss(capability, &raw_body);
        return Err(1);
    }
    match generate::generate(body, abis, request.options) {
        Ok(record) => record.emit().map_err(|_| {
            set_error_name("failed to emit generated object".to_owned(), "EffectFailed");
            2
        }),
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
    catch_stage("verify", "generate.unknown", || {
        let Some(bytes) = request_bytes(request, request_len) else {
            set_error_name("invalid verification request".to_owned(), "EffectFailed");
            return 2;
        };
        if let Err(error) = verify_request(bytes) {
            set_error_name(error, "VerifyFailed");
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
    catch_stage("generate", "generate.unknown", || {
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
    catch_stage("read-instance", "generate.unknown", || {
        if std::env::var_os("CRABINARY_ADAPTER_COPY").is_some() {
            return 1;
        }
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
    catch_stage("publish-instance", "generate.unknown", || {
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
    catch_stage("report-miss", "generate.unknown", || {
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
        if state_value.crash.is_some() {
            drop(guard);
            return respond(reply, Vec::new());
        }
        if state_value.miss.is_none() {
            state_value.miss = Some(capability);
            state_value.sources = sources_of_files(&sources);
        }
        drop(guard);
        respond(reply, Vec::new())
    })
}
