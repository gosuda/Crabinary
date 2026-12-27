//! Compiler role loading and execution.

pub mod loader;

mod callbacks;
mod finish;
mod install;
mod lane;
mod receipts;
mod report;
mod staging;

use std::ffi::{OsString, c_int};
use std::io::Write as _;
use std::os::unix::process::CommandExt as _;
use std::path::PathBuf;
use std::process::Command;

use receipt::digest::Digest;
use receipt::keys::Pin;
use receipt::lane::{GenerationLane, LaneReason};

use callbacks::RoleState;
use finish::{Attempt, Launch};
use loader::Adapter;
use loader::CallbackTable;
use staging::Staging;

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
    let error = Command::new(&exe)
        .args(args)
        .env("GLIBC_TUNABLES", "glibc.rtld.optional_static_tls=65536")
        .env("CRABINARY_TLS_REEXEC", "1")
        .exec();
    eprintln!("crab: EffectFailed: compiler role re-exec failed: {error}: check the executable");
    101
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

/// Answers a version query outside the role with the pinned compiler's own bytes and status.
///
/// # Errors
///
/// The pinned compiler cannot be located or started.
pub fn pinned_version(args: &[OsString]) -> std::io::Result<u8> {
    let rustc =
        pin_rustc().ok_or_else(|| std::io::Error::other("neither RUSTUP_HOME nor HOME is set"))?;
    let status = Command::new(rustc).args(args).status()?;
    Ok(exit_code(&Ok(status)))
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

fn install_state(decision: &lane::LaneDecision) {
    callbacks::install(RoleState {
        allowed: decision.allowed.clone(),
        miss: None,
        error: None,
        sources: Vec::new(),
        grants: decision.grants.clone(),
        used: Vec::new(),
        crash: None,
        pending: None,
        error_name: None,
        reply: Vec::new(),
    });
}

fn report_descriptor() -> c_int {
    std::env::var("CRABINARY_REPORT_FD")
        .ok()
        .and_then(|value| value.parse::<c_int>().ok())
        .unwrap_or(-1)
}

/// Forced attempts can write dependency files before capability detection finishes.
fn stage(args: &[OsString], launch: &Launch) -> std::io::Result<Staging> {
    let mut staging = if launch.forced || (launch.lane == 0 && launch.report_fd < 0) {
        Staging::new(args)?
    } else {
        Staging::none(args)
    };
    if launch.forced {
        staging.retain_objects();
    }
    Ok(staging)
}

fn attempt_role(args: &[OsString], launch: &Launch) -> u8 {
    const FAILED: &str = "crab: EffectFailed: effect failed: check the effect receipt";
    let adapter = match Adapter::load(launch.store_root.as_deref()) {
        Ok(adapter) => adapter,
        Err(error) => return finish::load_failed(launch, &error),
    };
    let Ok(staging) = stage(args, launch) else {
        return finish::effect_failed(launch, FAILED);
    };
    let start = std::time::Instant::now();
    let (code, capture) = invoke_role(&adapter, &staging.args, launch);
    let attempt = Attempt {
        status: u8::try_from(code).unwrap_or(101),
        elapsed_us: u64::try_from(start.elapsed().as_micros()).unwrap_or(u64::MAX),
        staging,
        capture,
    };
    finish::finish(args, launch, attempt)
}

fn run_role(args: &[OsString]) -> u8 {
    const FAILED: &str = "crab: EffectFailed: effect failed: check the effect receipt";
    let Some(pin) = pin_value() else {
        eprintln!("{FAILED}");
        return 101;
    };
    let Some(unit_key) = lane::key_for(args, pin) else {
        eprintln!("{FAILED}");
        return 101;
    };
    let mut launch = Launch {
        report_fd: report_descriptor(),
        unit_key,
        store_root: lane::store_root(),
        lane: 1,
        restart: None,
        forced: false,
        child: std::env::var_os("CRABINARY_RESTART").is_some_and(|value| !value.is_empty()),
    };
    let Ok(decision) = lane::decide(args, pin, unit_key) else {
        return finish::effect_failed(&launch, FAILED);
    };
    install_state(&decision);
    launch.lane = decision.lane;
    launch.forced = decision.forced;
    launch.restart = decision.restart;
    launch.child = launch.child && !launch.forced;
    attempt_role(args, &launch)
}

fn invoke_role(
    adapter: &Adapter,
    args: &[OsString],
    launch: &Launch,
) -> (c_int, Option<loader::CapturedStderr>) {
    let table = CallbackTable {
        state: std::ptr::null_mut(),
        verify: callbacks::verify_callback,
        generate: callbacks::generate_callback,
        read_instance: callbacks::read_instance_callback,
        publish_instance: callbacks::publish_instance_callback,
        report_miss: callbacks::report_miss_callback,
    };
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push(
        std::env::current_exe()
            .ok()
            .and_then(|path| path.file_name().map(std::ffi::OsStr::to_os_string))
            .unwrap_or_default(),
    );
    full_args.extend(args.iter().cloned());
    let capture = if launch.lane == 0 {
        loader::CapturedStderr::begin()
    } else {
        None
    };
    let code = adapter.invoke(&full_args, launch.lane, &table, launch.report_fd);
    (code, capture)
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
