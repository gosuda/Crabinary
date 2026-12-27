//! What one compiler role does after the adapter returns: reports, miss and
//! crash restarts, publication (S1 task 13, D21, D51).

use std::ffi::{OsString, c_int};
use std::os::unix::process::ExitStatusExt as _;
use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::capability::{Capability, CapabilityMiss};
use receipt::digest::Digest;
use receipt::keys::UnitKey;

use super::callbacks::{self, CrashInfo, Outcome};
use super::loader::{CapturedStderr, LoadError};
use super::report::{self, ErrorReport};
use super::staging::Staging;
use super::{exit_code, receipts};

/// The launch facts that decide how an attempt ends.
pub(super) struct Launch {
    pub(super) report_fd: c_int,
    pub(super) unit_key: UnitKey,
    pub(super) store_root: Option<PathBuf>,
    pub(super) lane: u8,
    pub(super) restart: Option<Capability>,
    pub(super) forced: bool,
    /// This process is the reference child of a restart.
    pub(super) child: bool,
}

/// One finished adapter call.
pub(super) struct Attempt {
    pub(super) status: u8,
    pub(super) elapsed_us: u64,
    pub(super) staging: Staging,
    pub(super) capture: Option<CapturedStderr>,
}

fn emit(launch: &Launch, line: &[u8]) {
    if !report::write_report(launch.report_fd, line) {
        eprintln!("crab: EffectFailed: effect failed: check the effect receipt");
    }
}

fn fail(launch: &Launch, report: &ErrorReport<'_>, diagnostic: &str) -> u8 {
    if launch.report_fd >= 0 {
        let line = report::error_line(report, launch.unit_key);
        emit(launch, &line);
    } else {
        eprintln!("{diagnostic}");
    }
    101
}

/// Reports an `EffectFailed` of subtype `other`.
pub(super) fn effect_failed(launch: &Launch, diagnostic: &str) -> u8 {
    let report = ErrorReport {
        name: "EffectFailed",
        subtype: Some("other"),
        path: None,
    };
    fail(launch, &report, diagnostic)
}

fn store_write_failed(launch: &Launch, path: &Path) -> u8 {
    let report = ErrorReport {
        name: "StoreWriteFailed",
        subtype: None,
        path: Some(path),
    };
    let diagnostic = format!(
        "crab: StoreWriteFailed: store write failed at {}: check free space and write access",
        path.display()
    );
    fail(launch, &report, &diagnostic)
}

/// Reports why the adapter did not load.
pub(super) fn load_failed(launch: &Launch, error: &LoadError) -> u8 {
    match error {
        LoadError::AdapterDamaged => {
            let report = ErrorReport {
                name: "AdapterDamaged",
                subtype: Some("load"),
                path: None,
            };
            let diagnostic =
                "crab: AdapterDamaged: adapter load failed: check the adapter and the pin";
            fail(launch, &report, diagnostic)
        }
        LoadError::StoreWriteFailed(path) => store_write_failed(launch, path),
        LoadError::StoreMissing => {
            let report = ErrorReport {
                name: "StoreWriteFailed",
                subtype: None,
                path: Some(Path::new("")),
            };
            let diagnostic =
                "crab: StoreWriteFailed: store directory unresolved: set CRABINARY_STORE";
            fail(launch, &report, diagnostic)
        }
    }
}

fn persist_miss(
    store_root: Option<&Path>,
    unit_key: UnitKey,
    capability: &Capability,
    sources: &[(PathBuf, Digest)],
) -> Option<PathBuf> {
    if std::env::var_os("CRABINARY_ADAPTER_COPY").is_some() {
        return None;
    }
    let root = store_root?;
    let store = store::Store::new(root.to_path_buf());
    let key = store::RecordKey::new(store::RecordKind::Restart, unit_key.digest());
    let entry = CapabilityMiss::new(unit_key, capability.clone(), sources.to_vec());
    let error = store.record_miss(key, entry).err()?;
    Some(
        error
            .path()
            .map_or_else(|| root.to_path_buf(), Clone::clone),
    )
}

fn restart_child(args: &[OsString], capability: &Capability, store_failure: Option<&Path>) -> u8 {
    let Ok(exe) = std::env::current_exe() else {
        eprintln!(
            "crab: EffectFailed: reference-compiler startup failed: check the effect receipt"
        );
        return 101;
    };
    let mut command = Command::new(exe);
    command
        .args(args)
        .env("CRABINARY_RESTART", String::from(capability.clone()))
        .env_remove("CRABINARY_FORCE_LANE")
        .env_remove("CRABINARY_CANDIDATE_FD")
        .env_remove("CRABINARY_REPORT_FD")
        .env_remove("CRABINARY_UNIT_KEY")
        .env_remove("CRABINARY_STORE_FAILURE");
    if let Some(path) = store_failure {
        command.env("CRABINARY_STORE_FAILURE", path);
    }
    let status = command.status();
    match &status {
        Ok(ended) => {
            if let Some(signal) = ended.signal() {
                eprintln!(
                    "crab: EffectFailed: reference-compiler ended on signal {signal}: check the effect receipt"
                );
            }
        }
        Err(_) => eprintln!(
            "crab: EffectFailed: reference-compiler startup failed: check the effect receipt"
        ),
    }
    exit_code(&status)
}

fn handle_miss(
    args: &[OsString],
    launch: &Launch,
    capability: &Capability,
    sources: &[(PathBuf, Digest)],
) -> u8 {
    if launch.forced || launch.report_fd >= 0 {
        let line = report::miss_line(capability, sources, launch.unit_key);
        emit(launch, &line);
        return 101;
    }
    if launch.child {
        return effect_failed(
            launch,
            "crab: EffectFailed: effect failed: check the effect receipt",
        );
    }
    let store_failure = persist_miss(
        launch.store_root.as_deref(),
        launch.unit_key,
        capability,
        sources,
    );
    restart_child(args, capability, store_failure.as_deref())
}

fn handle_crash(args: &[OsString], launch: &Launch, crash: &CrashInfo) -> u8 {
    if launch.forced || launch.report_fd >= 0 {
        let line = report::crash_line(
            &crash.capability,
            crash.stage,
            &crash.grants,
            launch.unit_key,
        );
        emit(launch, &line);
        return 101;
    }
    if crash.grants.is_empty() {
        return effect_failed(
            launch,
            "crab: EffectFailed: crash before first grant use: check the panicking stage",
        );
    }
    for (capability, binding) in &crash.grants {
        if let Err(error) = receipt::revoke::revoke(capability, binding) {
            let diagnostic = format!(
                "crab: EffectFailed: {error}: check authority directory access and free space"
            );
            return effect_failed(launch, &diagnostic);
        }
    }
    if launch.child {
        return effect_failed(
            launch,
            "crab: EffectFailed: effect failed: check the effect receipt",
        );
    }
    restart_child(args, &crash.capability, None)
}

fn typed_error(launch: &Launch, name: &str, error: &str) -> u8 {
    if name == "VerifyFailed" {
        let report = ErrorReport {
            name,
            subtype: None,
            path: None,
        };
        let diagnostic = "crab: VerifyFailed: instance verification failed: check the unit receipt";
        return fail(launch, &report, diagnostic);
    }
    let diagnostic = format!("crab: EffectFailed: {error}: check the effect receipt");
    effect_failed(launch, &diagnostic)
}

fn report_done(outputs: &[(PathBuf, Digest)], launch: &Launch, outcome: &Outcome) -> u8 {
    let generation = if launch.lane == 0 {
        "ProductCode"
    } else {
        "ReferenceCode"
    };
    let line = report::done_line(
        "ReferenceFront",
        generation,
        &outcome.used,
        outputs,
        launch.unit_key,
    );
    if report::write_report(launch.report_fd, &line) {
        0
    } else {
        101
    }
}

fn record_receipt(args: &[OsString], launch: &Launch, elapsed_us: u64) -> u8 {
    let store_failure = std::env::var("CRABINARY_STORE_FAILURE")
        .ok()
        .filter(|value| launch.child && !value.is_empty());
    let recorded = receipts::record(
        args,
        launch.lane,
        elapsed_us,
        launch.restart.as_ref(),
        store_failure.as_deref(),
    );
    match recorded {
        Ok(()) => 0,
        Err(error) => {
            eprintln!("{}", receipts::diagnostic(&error));
            101
        }
    }
}

fn discard_failed(launch: &Launch, path: &Path, capture: Option<CapturedStderr>) -> u8 {
    if let Some(capture) = capture {
        capture.discard();
    }
    store_write_failed(launch, path)
}

/// Publishes the outputs, then the held diagnostics, then the report or receipt.
fn publish(args: &[OsString], launch: &Launch, outcome: &Outcome, attempt: Attempt) -> u8 {
    let published = match (attempt.status, launch.report_fd >= 0) {
        (0, true) => attempt.staging.publish_report(),
        (0, false) => attempt.staging.publish().map(|()| Vec::new()),
        _ => {
            drop(attempt.staging);
            Ok(Vec::new())
        }
    };
    let (outputs, capture) = match published {
        Ok(outputs) => (outputs, attempt.capture),
        Err(path) => return discard_failed(launch, &path, attempt.capture),
    };
    if let Some(capture) = capture {
        capture.flush();
    }
    if attempt.status != 0 {
        return attempt.status;
    }
    if launch.report_fd >= 0 {
        return report_done(&outputs, launch, outcome);
    }
    if launch.forced {
        return 0;
    }
    record_receipt(args, launch, attempt.elapsed_us)
}

/// Ends one attempt. A crash, typed error or miss discards its outputs and
/// diagnostics before anything else runs.
pub(super) fn finish(args: &[OsString], launch: &Launch, attempt: Attempt) -> u8 {
    let outcome = callbacks::outcome();
    if outcome.crash.is_none() && outcome.error.is_none() && outcome.miss.is_none() {
        return publish(args, launch, &outcome, attempt);
    }
    drop(attempt.staging);
    if let Some(capture) = attempt.capture {
        capture.discard();
    }
    if let Some(crash) = &outcome.crash {
        return handle_crash(args, launch, crash);
    }
    if let Some(error) = &outcome.error {
        let name = outcome.error_name.unwrap_or("EffectFailed");
        return typed_error(launch, name, error);
    }
    outcome.miss.as_ref().map_or(101, |(capability, sources)| {
        handle_miss(args, launch, capability, sources)
    })
}
