//! Post-invocation D51 reporting, restart persistence, crash revocation and fallback.

use std::ffi::{OsString, c_int};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::capability::Capability;
use receipt::grant::Binding;
use receipt::keys::{Pin, UnitKey};
use store::{CapabilityMiss, RecordKey, RecordKind, Store};

use super::loader::{LoadError, write_descriptor};
use super::state::{FailureKind, HOST_PATH_CODEC, RoleState};
use super::unit_receipt::{self, ReferenceOrigin, UnitAttempt};
use super::wire_json::{
    format_crash_line, format_done_line, format_load_error_line, format_miss_line,
    format_named_error_line,
};
use crate::authority_host::PLATFORM_AUTHORITY_HOST;
use crate::compiler_1_101;

/// Invocation context driving post-adapter reporting and restart handling.
pub struct ReportContext<'a> {
    /// Original role arguments (without `argv[0]`).
    pub args: &'a [OsString],
    /// Embedded toolchain pin.
    pub pin: Pin,
    /// Selected lane byte (`0` = `ProductCode`, `1` = `ReferenceCode`).
    pub lane: u8,
    /// Cause of `ReferenceCode` when selected before or during analysis.
    pub origin: ReferenceOrigin,
    /// Whether `CRABINARY_FORCE_LANE` was active.
    pub forced: bool,
    /// Whether `CRABINARY_ADAPTER_COPY` (`--no-store`) was active.
    pub no_store: bool,
    /// Optional report pipe file descriptor (`< 0` when absent).
    pub report_fd: c_int,
    /// Resolved store directory when store writes are active.
    pub store_root: Option<PathBuf>,
    /// Wall-clock compile duration in microseconds.
    pub elapsed_us: u64,
}

/// Emits a typed load error to `stderr` (and `report_fd` when present) and returns `101`.
#[must_use]
pub fn report_load_failure(error: &LoadError, unit_key: UnitKey, report_fd: c_int) -> u8 {
    eprintln!("{}", error.diagnostic());
    if report_fd >= 0
        && let Some(line) = format_load_error_line(error, unit_key)
    {
        let _ = write_descriptor(report_fd, &line);
    }
    101
}

/// Emits an `EffectFailed` diagnostic (and `report_fd` record when present) and returns `101`.
#[must_use]
pub fn report_effect_failed(diagnostic: &str, unit_key: Option<UnitKey>, report_fd: c_int) -> u8 {
    eprintln!("{diagnostic}");
    if report_fd >= 0
        && let Some(key) = unit_key
        && let Some(line) = format_named_error_line("EffectFailed", None, Some("other"), key)
    {
        let _ = write_descriptor(report_fd, &line);
    }
    101
}

/// Finalizes the unit outcome after `crabinary_adapter_v1` returns.
#[must_use]
pub fn finish(
    ctx: &ReportContext<'_>,
    state: &mut RoleState,
    exit_code: c_int,
    captured_stderr: &[u8],
) -> u8 {
    match state.take_failure() {
        Some(FailureKind::Miss(miss)) => {
            cleanup_aborted_outputs(state.aborted_outputs());
            handle_miss(ctx, &miss)
        }
        Some(FailureKind::Crash { capability, grants }) => {
            cleanup_aborted_outputs(state.aborted_outputs());
            handle_crash(ctx, state.unit_key(), &capability, &grants)
        }
        Some(FailureKind::StoreWriteFailed(path)) => {
            cleanup_aborted_outputs(state.aborted_outputs());
            handle_store_write_failed(ctx.report_fd, state.unit_key(), &path)
        }
        Some(FailureKind::VerifyFailed) => {
            cleanup_aborted_outputs(state.aborted_outputs());
            handle_verify_failed(ctx.report_fd, state.unit_key())
        }
        None => handle_normal_completion(ctx, state, exit_code, captured_stderr),
    }
}

fn handle_miss(ctx: &ReportContext<'_>, miss: &CapabilityMiss) -> u8 {
    if ctx.forced {
        emit_line(ctx.report_fd, format_miss_line(miss));
        return 101;
    }
    if ctx.report_fd >= 0 {
        if let Some(line) = format_miss_line(miss) {
            let _ = write_descriptor(ctx.report_fd, &line);
        }
        return 101;
    }
    if !ctx.no_store
        && let Some(root) = &ctx.store_root
    {
        let store = Store::new(root.clone(), &HOST_PATH_CODEC);
        let key = RecordKey::new(RecordKind::Restart, miss.unit_key().digest());
        let _ = store.record_miss(key, miss.clone());
    }
    spawn_restart_child(ctx.args, miss.capability())
}

fn handle_crash(
    ctx: &ReportContext<'_>,
    unit_key: UnitKey,
    capability: &Capability,
    grants: &[(Capability, Binding)],
) -> u8 {
    if grants.is_empty() {
        return report_effect_failed(
            "crab: EffectFailed: generator panic before grant check: rebuild the workspace",
            Some(unit_key),
            ctx.report_fd,
        );
    }
    if ctx.forced {
        emit_line(
            ctx.report_fd,
            format_crash_line(unit_key, capability, grants),
        );
        return 101;
    }
    if ctx.report_fd >= 0 {
        if let Some(line) = format_crash_line(unit_key, capability, grants) {
            let _ = write_descriptor(ctx.report_fd, &line);
        }
        return 101;
    }
    let authority = platform::fs::authority_directory();
    for (used_cap, binding) in grants {
        if receipt::revoke::revoke_in(
            authority.as_deref(),
            used_cap,
            binding,
            &PLATFORM_AUTHORITY_HOST,
        )
        .is_err()
        {
            eprintln!(
                "crab: EffectFailed: failed to append revocation ledger: check authority permissions"
            );
            return 101;
        }
    }
    spawn_restart_child(ctx.args, capability)
}

fn handle_store_write_failed(report_fd: c_int, unit_key: UnitKey, path: &Path) -> u8 {
    if report_fd >= 0 {
        let path_str = Some(path.to_string_lossy().into_owned());
        if let Some(line) = format_named_error_line("StoreWriteFailed", path_str, None, unit_key) {
            let _ = write_descriptor(report_fd, &line);
        }
    } else {
        eprintln!(
            "crab: StoreWriteFailed: store write failed: {}: check store permissions",
            path.display()
        );
    }
    101
}

fn handle_verify_failed(report_fd: c_int, unit_key: UnitKey) -> u8 {
    if report_fd >= 0 {
        if let Some(line) = format_named_error_line("VerifyFailed", None, None, unit_key) {
            let _ = write_descriptor(report_fd, &line);
        }
    } else {
        eprintln!("crab: VerifyFailed: instance verification failed: rebuild the workspace");
    }
    101
}

fn handle_normal_completion(
    ctx: &ReportContext<'_>,
    state: &RoleState,
    exit_code: c_int,
    captured_stderr: &[u8],
) -> u8 {
    let status = u8::try_from(exit_code).unwrap_or(101);
    let eff_lane = state.effective_lane(ctx.lane);
    if status == 0
        && !ctx.forced
        && ctx.report_fd < 0
        && let Err(failed_path) =
            persist_unit_receipt_if_needed(ctx, state, eff_lane, captured_stderr)
    {
        return handle_store_write_failed(ctx.report_fd, state.unit_key(), &failed_path);
    }
    if !captured_stderr.is_empty() {
        let _ = std::io::stderr().write_all(captured_stderr);
        let _ = std::io::stderr().flush();
    }
    if status == 0 && ctx.report_fd >= 0 {
        let used = state.sorted_used_grants();
        let Some(line) =
            format_done_line(eff_lane, state.unit_key(), &used, state.expected_outputs())
        else {
            return 101;
        };
        if write_descriptor(ctx.report_fd, &line).is_err() {
            return 101;
        }
    }
    status
}

fn persist_unit_receipt_if_needed(
    ctx: &ReportContext<'_>,
    state: &RoleState,
    eff_lane: u8,
    captured_stderr: &[u8],
) -> Result<(), PathBuf> {
    if !unit_receipt::should_persist(ctx.args) {
        return Ok(());
    }
    let cwd = platform::process::working_directory().unwrap_or_else(|_| PathBuf::from("."));
    let facts = compiler_1_101::collect_unit_facts(
        ctx.args,
        &cwd,
        state.expected_outputs(),
        captured_stderr,
    );
    let attempt = UnitAttempt {
        args: ctx.args,
        pin: ctx.pin,
        eff_lane,
        origin: &ctx.origin,
        state,
        facts: &facts,
        elapsed_us: ctx.elapsed_us,
    };
    unit_receipt::persist(&attempt)
}

fn emit_line(report_fd: c_int, line: Option<Vec<u8>>) {
    let Some(bytes) = line else {
        return;
    };
    if report_fd >= 0 {
        let _ = write_descriptor(report_fd, &bytes);
    } else {
        let _ = std::io::stderr().write_all(&bytes);
        let _ = std::io::stderr().flush();
    }
}

fn spawn_restart_child(args: &[OsString], capability: &Capability) -> u8 {
    let Ok(exe) = platform::process::current_executable() else {
        return 101;
    };
    let cap_name = String::from(capability.clone());
    let status = Command::new(&exe)
        .args(args)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_RESTART", cap_name)
        .status();
    match status {
        Ok(exit) => exit
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(101),
        Err(_) => 101,
    }
}

fn cleanup_aborted_outputs(paths: &[PathBuf]) {
    for path in paths {
        let _ = fs::remove_file(path);
    }
}
