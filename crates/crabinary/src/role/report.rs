//! Post-invocation D51 reporting, restart persistence, crash revocation and fallback.

use std::ffi::{OsString, c_int};
use std::fs;
use std::io::Write as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use platform::process::{ExitKind, exit_kind};
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::Binding;
use receipt::keys::{Pin, UnitKey};
use store::{CapabilityMiss, RecordKey, RecordKind, Store};

use super::loader::{LoadError, write_descriptor};
use super::staging::Staging;
use super::state::{FailureKind, HOST_PATH_CODEC, RoleState};
use super::unit_receipt::{self, ReferenceOrigin, UnitAttempt};
use super::wire_json::{
    DoneOutputs, format_crash_line, format_done_line, format_load_error_line, format_miss_line,
    format_named_error_line,
};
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
pub(super) fn finish(
    ctx: &ReportContext<'_>,
    state: &mut RoleState,
    result: (c_int, Vec<u8>),
    staging: Option<Staging>,
) -> u8 {
    let Some(failure) = state.take_failure() else {
        return handle_normal_completion(ctx, state, result, staging);
    };
    if staging.is_none() {
        for path in state.aborted_outputs() {
            let _ = fs::remove_file(path);
        }
    }
    drop(staging);
    drop(result);
    match failure {
        FailureKind::Miss(miss) => handle_miss(ctx, &miss),
        FailureKind::Refused(capability) => report_effect_failed(
            &refusal_diagnostic(&capability),
            Some(state.unit_key()),
            ctx.report_fd,
        ),
        FailureKind::Crash { capability, grants } => {
            handle_crash(ctx, state.unit_key(), &capability, &grants)
        }
        FailureKind::StoreWriteFailed(path) => {
            handle_store_write_failed(ctx.report_fd, state.unit_key(), &path)
        }
        FailureKind::VerifyFailed => handle_verify_failed(ctx.report_fd, state.unit_key()),
    }
}

pub(super) fn refusal_diagnostic(capability: &Capability) -> String {
    let name = String::from(capability.clone());
    format!(
        "crab: EffectFailed: product lowering refused allowed capability {name}: check the effect receipt"
    )
}

fn handle_miss(ctx: &ReportContext<'_>, miss: &CapabilityMiss) -> u8 {
    if ctx.forced || ctx.report_fd >= 0 {
        emit_line(ctx.report_fd, format_miss_line(miss));
        return 101;
    }
    if matches!(ctx.origin, ReferenceOrigin::Restart(_)) {
        return report_effect_failed(
            "crab: EffectFailed: effect failed: check the effect receipt",
            Some(miss.unit_key()),
            ctx.report_fd,
        );
    }
    let store_failure = ctx.store_root.as_ref().and_then(|root| {
        let store = Store::new(root.clone(), &HOST_PATH_CODEC);
        let key = RecordKey::new(RecordKind::Restart, miss.unit_key().digest());
        let error = store.record_miss(key, miss.clone()).err()?;
        Some(error.path().unwrap_or(root).clone())
    });
    spawn_restart_child(ctx.args, miss.capability(), store_failure.as_deref())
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
    if ctx.forced || ctx.report_fd >= 0 {
        emit_line(
            ctx.report_fd,
            format_crash_line(unit_key, capability, grants),
        );
        return 101;
    }
    let authority = platform::fs::authority_directory();
    for (used_cap, binding) in grants {
        if receipt::revoke::revoke_in(
            authority.as_deref(),
            used_cap,
            binding,
            &platform::fs::Authority,
        )
        .is_err()
        {
            eprintln!(
                "crab: EffectFailed: failed to append revocation ledger: check authority permissions"
            );
            return 101;
        }
    }
    spawn_restart_child(ctx.args, capability, None)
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
    state: &mut RoleState,
    result: (c_int, Vec<u8>),
    staging: Option<Staging>,
) -> u8 {
    let (exit_code, mut diagnostics) = result;
    let status = u8::try_from(exit_code).unwrap_or(101);
    if status != 0 {
        if staging.is_some() {
            super::staging::discard_artifacts(&mut diagnostics);
        }
        drop(staging);
        release_diagnostics(&diagnostics);
        return status;
    }
    let installed = match publish(
        staging,
        &mut state.expected_outputs,
        &mut diagnostics,
        ctx.report_fd,
    ) {
        Ok(outputs) => outputs,
        Err(path) => return handle_store_write_failed(ctx.report_fd, state.unit_key(), &path),
    };
    let eff_lane = state.effective_lane(ctx.lane);
    if !ctx.forced
        && ctx.report_fd < 0
        && let Err(path) = persist_unit_receipt_if_needed(ctx, state, eff_lane, &diagnostics)
    {
        return handle_store_write_failed(ctx.report_fd, state.unit_key(), &path);
    }
    release_diagnostics(&diagnostics);
    report_done(ctx.report_fd, state, eff_lane, installed)
}

fn report_done(
    report_fd: c_int,
    state: &RoleState,
    eff_lane: u8,
    installed: Option<Installed>,
) -> u8 {
    if report_fd < 0 {
        return 0;
    }
    let outputs = installed.map_or(
        DoneOutputs::Expected(&state.expected_outputs),
        DoneOutputs::Installed,
    );
    let used = state.sorted_used_grants();
    let Some(line) = format_done_line(eff_lane, state.unit_key(), &used, outputs) else {
        return 101;
    };
    match write_descriptor(report_fd, &line) {
        Ok(()) => 0,
        Err(_) => 101,
    }
}

type Installed = Vec<(PathBuf, Digest)>;

fn publish(
    staging: Option<Staging>,
    expected: &mut Vec<PathBuf>,
    diagnostics: &mut Vec<u8>,
    report_fd: c_int,
) -> Result<Option<Installed>, PathBuf> {
    let Some(staging) = staging else {
        return Ok(None);
    };
    staging.rebase_outputs(expected, diagnostics)?;
    if report_fd < 0 {
        staging.publish()?;
        return Ok(None);
    }
    let mut installed = staging.publish_report()?;
    if !expected.is_empty() {
        installed.retain(|(path, _)| expected.contains(path));
    }
    Ok(Some(installed))
}

fn release_diagnostics(diagnostics: &[u8]) {
    if !diagnostics.is_empty() {
        let _ = std::io::stderr().write_all(diagnostics);
        let _ = std::io::stderr().flush();
    }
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
        &state.expected_outputs,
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
        release_diagnostics(&bytes);
    }
}

fn spawn_restart_child(
    args: &[OsString],
    capability: &Capability,
    store_failure: Option<&Path>,
) -> u8 {
    const STARTUP: &str =
        "crab: EffectFailed: reference-compiler startup failed: check the effect receipt";
    let Ok(exe) = platform::process::current_executable() else {
        eprintln!("{STARTUP}");
        return 101;
    };
    let mut command = Command::new(exe);
    command
        .args(args)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_RESTART", String::from(capability.clone()))
        .env_remove("CRABINARY_FORCE_LANE")
        .env_remove("CRABINARY_CANDIDATE_FD")
        .env_remove("CRABINARY_REPORT_FD")
        .env_remove("CRABINARY_UNIT_KEY")
        .env_remove("CRABINARY_STORE_FAILURE");
    if let Some(path) = store_failure {
        command.env("CRABINARY_STORE_FAILURE", path);
    }
    match command.status().map(exit_kind) {
        Ok(ExitKind::Code(code)) => return u8::try_from(code).unwrap_or(101),
        Ok(ExitKind::Signal(signal)) => eprintln!(
            "crab: EffectFailed: reference-compiler ended on signal {signal}: check the effect receipt"
        ),
        Ok(ExitKind::Unknown) | Err(_) => eprintln!("{STARTUP}"),
    }
    101
}
