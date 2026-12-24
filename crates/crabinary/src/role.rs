//! Compiler role loading and execution.

pub mod loader;

mod callbacks;
mod lane;
mod receipts;

use std::ffi::{OsString, c_int};
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::capability::{Capability, CapabilityMiss};
use receipt::digest::Digest;
use receipt::keys::{Pin, UnitKey};
use receipt::lane::{GenerationLane, LaneReason};
use serde::Serialize;

use callbacks::RoleState;
use loader::Adapter;
use loader::CallbackTable;

fn pin_value() -> Option<Pin> {
    Digest::from_hex(crate::PIN_DIGEST).ok().map(Pin::new)
}

fn pin_rustc() -> Option<PathBuf> {
    let rustup_home = std::env::var_os("RUSTUP_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|value| PathBuf::from(value).join(".rustup"))
        })?;
    Some(
        rustup_home
            .join("toolchains")
            .join("1.100.1-x86_64-unknown-linux-gnu")
            .join("bin")
            .join("rustc"),
    )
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
        _ => crate::policy::compute(&[]).ok(),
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
    let has_tls_tunable = std::env::var_os("GLIBC_TUNABLES").is_some_and(|value| {
        value
            .to_string_lossy()
            .contains("glibc.rtld.optional_static_tls")
    });
    let has_reexec =
        std::env::var_os("CRABINARY_TLS_REEXEC").as_deref() == Some(std::ffi::OsStr::new("1"));
    !has_tls_tunable && !has_reexec
}

fn reexec(args: &[OsString]) -> u8 {
    let Ok(exe) = std::env::current_exe() else {
        return 101;
    };
    let status = Command::new(&exe)
        .args(args)
        .env("GLIBC_TUNABLES", "glibc.rtld.optional_static_tls=65536")
        .env("CRABINARY_TLS_REEXEC", "1")
        .status();
    exit_code(&status)
}

fn exit_code(status: &std::io::Result<std::process::ExitStatus>) -> u8 {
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

#[derive(Serialize)]
struct SourceLine {
    digest: String,
    path: String,
}

#[derive(Serialize)]
struct MissBody {
    capability: String,
    sources: Vec<SourceLine>,
    unit_key: String,
}

#[derive(Serialize)]
struct MissLine {
    miss: MissBody,
}

fn miss_line(capability: &Capability, sources: &[(PathBuf, Digest)], unit_key: UnitKey) -> Vec<u8> {
    let sources = sources
        .iter()
        .map(|(path, digest)| SourceLine {
            digest: digest.to_hex(),
            path: path.to_string_lossy().into_owned(),
        })
        .collect();
    let report = MissLine {
        miss: MissBody {
            capability: String::from(capability.clone()),
            sources,
            unit_key: unit_key.digest().to_hex(),
        },
    };
    receipt::canonical::to_line(&report).unwrap_or_default()
}

fn write_report(report_fd: c_int, bytes: &[u8]) -> bool {
    if report_fd < 0 {
        return std::io::stderr().write_all(bytes).is_ok();
    }
    loader::write_descriptor(report_fd, bytes)
}

fn persist_miss(
    store_root: Option<&Path>,
    unit_key: UnitKey,
    capability: &Capability,
    sources: &[(PathBuf, Digest)],
) {
    if std::env::var_os("CRABINARY_ADAPTER_COPY").is_some() {
        return;
    }
    let Some(root) = store_root else {
        return;
    };
    let store = store::Store::new(root.to_path_buf());
    let key = store::RecordKey::new(store::RecordKind::Restart, unit_key.digest());
    let entry = CapabilityMiss::new(unit_key, capability.clone(), sources.to_vec());
    let _ = store.record_miss(key, entry);
}

fn restart_child(args: &[OsString], capability: &Capability) -> u8 {
    let Ok(exe) = std::env::current_exe() else {
        return 101;
    };
    let status = Command::new(exe)
        .args(args)
        .env("CRABINARY_RESTART", String::from(capability.clone()))
        .env_remove("CRABINARY_FORCE_LANE")
        .env_remove("CRABINARY_CANDIDATE_FD")
        .env_remove("CRABINARY_REPORT_FD")
        .status();
    exit_code(&status)
}

fn decode_views(forced_lane: u8) -> Result<Vec<receipt::candidate::CandidateView>, u8> {
    let lane = if forced_lane == 0 {
        GenerationLane::ProductCode
    } else {
        GenerationLane::ReferenceCode {
            reason: LaneReason::new("forced").ok_or(101)?,
            capability: None,
        }
    };
    receipt::candidate::decode_candidate(&lane).map_err(|_| 101)
}

struct RolePipes {
    adapter: Adapter,
    table: CallbackTable,
    report_fd: c_int,
    unit_key: UnitKey,
    lane: u8,
    restart: Option<Capability>,
    forced: bool,
}

fn run_role(args: &[OsString]) -> u8 {
    let Some(pin) = pin_value() else {
        eprintln!("crab: EffectFailed: effect failed: check the effect receipt");
        return 101;
    };
    let Some(unit_key) = lane::key_for(args, pin) else {
        eprintln!("crab: EffectFailed: effect failed: check the effect receipt");
        return 101;
    };
    let Ok(decision) = lane::decide(args, pin, unit_key) else {
        eprintln!("crab: EffectFailed: effect failed: check the effect receipt");
        return 101;
    };
    let store_root = lane::store_root();
    let adapter = match load_adapter(store_root.as_deref()) {
        Ok(adapter) => adapter,
        Err(status) => return status,
    };
    callbacks::install(RoleState {
        allowed: decision.allowed.clone(),
        miss: None,
        error: None,
        sources: Vec::new(),
        reply: Vec::new(),
    });
    let table = CallbackTable {
        state: std::ptr::null_mut(),
        verify: callbacks::verify_callback,
        generate: callbacks::generate_callback,
        read_instance: callbacks::read_instance_callback,
        publish_instance: callbacks::publish_instance_callback,
        report_miss: callbacks::report_miss_callback,
    };
    let pipes = RolePipes {
        adapter,
        table,
        report_fd: std::env::var("CRABINARY_REPORT_FD")
            .ok()
            .and_then(|value| value.parse::<c_int>().ok())
            .unwrap_or(-1),
        unit_key,
        lane: decision.lane,
        restart: decision.restart.clone(),
        forced: decision.forced,
    };
    let start = std::time::Instant::now();
    let code = invoke_role(args, decision.lane, &pipes);
    let elapsed_micros = u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX);
    let status = u8::try_from(code).unwrap_or(101);
    finish_role(args, status, elapsed_micros, &pipes, store_root.as_deref())
}

fn invoke_role(args: &[OsString], lane: u8, pipes: &RolePipes) -> c_int {
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push(
        std::env::current_exe()
            .ok()
            .and_then(|path| path.file_name().map(std::ffi::OsStr::to_os_string))
            .unwrap_or_default(),
    );
    full_args.extend(args.iter().cloned());
    pipes
        .adapter
        .invoke(&full_args, lane, &pipes.table, pipes.report_fd)
}

fn finish_role(
    args: &[OsString],
    status: u8,
    elapsed_micros: u64,
    pipes: &RolePipes,
    store_root: Option<&Path>,
) -> u8 {
    let outcome = callbacks::outcome();
    if let Some(error) = outcome.error {
        eprintln!("crab: EffectFailed: {error}: check the effect receipt");
        return 101;
    }
    if let Some((capability, sources)) = outcome.miss {
        if pipes.forced || pipes.report_fd >= 0 {
            let line = miss_line(&capability, &sources, pipes.unit_key);
            let _ = write_report(pipes.report_fd, &line);
            return 101;
        }
        if pipes.restart.is_some() {
            return 101;
        }
        persist_miss(store_root, pipes.unit_key, &capability, &sources);
        return restart_child(args, &capability);
    }
    if status == 0 && !pipes.forced {
        let restart = pipes.restart.as_ref();
        if let Err(error) = receipts::record(args, pipes.lane, elapsed_micros, restart) {
            eprintln!("{}", receipts::diagnostic(&error));
            return 101;
        }
    }
    status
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
    run_role(args)
}
