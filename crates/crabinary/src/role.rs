//! Compiler role loading, pre-analysis lane selection and execution (D24, D51).

mod abi;
mod adapter_io;
mod env;
mod report;
mod state;
mod wire_json;

#[cfg(unix)]
pub mod loader;
#[cfg(not(unix))]
#[path = "role/loader_unsupported.rs"]
pub mod loader;

use std::ffi::{OsStr, OsString, c_int};
use std::path::{Path, PathBuf};

use env::{
    has_preclassified_emit, invocation_args, needs_reexec, reexec, target_of, version_status,
};
use loader::Adapter;
use receipt::candidate::{CandidateView, decode_candidate};
use receipt::digest::Digest;
use receipt::keys::{Pin, UnitKey};
use receipt::lane::{GenerationLane, LaneReason};
use report::{ReportContext, finish, report_effect_failed, report_load_failure};
use state::{AuthorityView, HOST_PATH_CODEC, RoleState};
use store::{RecordKey, RecordKind, Store, s1_unit_key};

const EMPTY_REASON: &str = "crab: EffectFailed: empty forced lane reason: rebuild the workspace";
const INVALID_FORCE_LANE: &str =
    "crab: EffectFailed: invalid CRABINARY_FORCE_LANE: set ProductCode or ReferenceCode";
const UNFORCED_CANDIDATE_FD: &str =
    "crab: EffectFailed: unforced CRABINARY_CANDIDATE_FD: unset CRABINARY_CANDIDATE_FD";
const INVALID_UNIT_KEY: &str =
    "crab: EffectFailed: invalid CRABINARY_UNIT_KEY: supply 64 lowercase hex digits";

type Launch = (u8, bool, Option<Vec<CandidateView>>);

#[derive(Debug, PartialEq, Eq)]
enum LaunchPlan {
    Unforced(u8),
    ForcedReference,
    ForcedCandidate(u8, GenerationLane),
}

fn forced_reference_lane() -> Result<GenerationLane, &'static str> {
    let reason = LaneReason::new("forced").ok_or(EMPTY_REASON)?;
    Ok(GenerationLane::ReferenceCode {
        reason,
        capability: None,
    })
}

fn classify_forced_lane(lane: &OsStr, candidate: bool) -> Result<LaunchPlan, &'static str> {
    match lane.to_str() {
        Some("ProductCode") => {
            let forced = GenerationLane::ProductCode;
            Ok(LaunchPlan::ForcedCandidate(0, forced))
        }
        Some("ReferenceCode") if candidate => {
            let forced = forced_reference_lane()?;
            Ok(LaunchPlan::ForcedCandidate(1, forced))
        }
        Some("ReferenceCode") => Ok(LaunchPlan::ForcedReference),
        _ => Err(INVALID_FORCE_LANE),
    }
}

fn classify_launch(
    force_lane: Option<&OsStr>,
    candidate_fd: Option<&OsStr>,
    restart: Option<&OsStr>,
) -> Result<LaunchPlan, &'static str> {
    if let Some(lane) = force_lane {
        return classify_forced_lane(lane, candidate_fd.is_some());
    }
    if candidate_fd.is_some() {
        return Err(UNFORCED_CANDIDATE_FD);
    }
    let lane = u8::from(restart.is_some_and(|value| !value.is_empty()));
    Ok(LaunchPlan::Unforced(lane))
}

fn decode_forced(
    lane: u8,
    forced: &GenerationLane,
    unit_key: Option<UnitKey>,
    report_fd: c_int,
) -> Result<Launch, u8> {
    match decode_candidate(forced) {
        Ok(views) => Ok((lane, true, Some(views))),
        Err(error) => {
            let msg =
                format!("crab: EffectFailed: {error}: supply a valid candidate record on stdin");
            Err(report_effect_failed(&msg, unit_key, report_fd))
        }
    }
}

fn prepare_launch(unit_key: Option<UnitKey>, report_fd: c_int) -> Result<Launch, u8> {
    let force_lane = std::env::var_os("CRABINARY_FORCE_LANE");
    let candidate_fd = std::env::var_os("CRABINARY_CANDIDATE_FD");
    let restart = std::env::var_os("CRABINARY_RESTART");
    let classified = classify_launch(
        force_lane.as_deref(),
        candidate_fd.as_deref(),
        restart.as_deref(),
    );
    let plan = match classified {
        Ok(plan) => plan,
        Err(diagnostic) => return Err(report_effect_failed(diagnostic, unit_key, report_fd)),
    };
    match plan {
        LaunchPlan::Unforced(lane) => Ok((lane, false, None)),
        LaunchPlan::ForcedReference => Ok((1, true, None)),
        LaunchPlan::ForcedCandidate(lane, forced) => {
            decode_forced(lane, &forced, unit_key, report_fd)
        }
    }
}

fn load_adapter(unit_key: UnitKey, report_fd: c_int) -> Result<Adapter, u8> {
    let loaded = if let Some(copy) = std::env::var_os("CRABINARY_ADAPTER_COPY") {
        Adapter::load_copy(Path::new(&copy))
    } else {
        let store_root = platform::fs::store_directory();
        Adapter::load(store_root.as_deref())
    };
    loaded.map_err(|error| report_load_failure(&error, unit_key, report_fd))
}

fn resolve_unit_key(args: &[OsString], pin: Pin, report_fd: c_int) -> Result<UnitKey, u8> {
    if let Some(raw) = std::env::var_os("CRABINARY_UNIT_KEY") {
        let Some(hex) = raw.to_str().filter(|text| !text.is_empty()) else {
            return Err(report_effect_failed(INVALID_UNIT_KEY, None, report_fd));
        };
        return Digest::from_hex(hex)
            .map(UnitKey::new)
            .map_err(|_| report_effect_failed(INVALID_UNIT_KEY, None, report_fd));
    }
    let cwd = platform::process::working_directory().unwrap_or_else(|_| PathBuf::from("."));
    let arg_bytes: Vec<Vec<u8>> = args
        .iter()
        .map(|arg| arg.as_os_str().as_encoded_bytes().to_vec())
        .collect();
    Ok(s1_unit_key(
        &arg_bytes,
        &cwd,
        Digest::of(crate::GRANTS),
        pin.digest(),
    ))
}

fn load_pin_and_unit_key(args: &[OsString], report_fd: c_int) -> Result<(Pin, UnitKey), u8> {
    let Ok(pin_digest) = Digest::from_hex(crate::PIN_DIGEST) else {
        return Err(report_effect_failed(
            "crab: EffectFailed: invalid embedded pin digest: rebuild the workspace",
            None,
            report_fd,
        ));
    };
    let pin = Pin::new(pin_digest);
    let unit_key = resolve_unit_key(args, pin, report_fd)?;
    if crate::GENERATOR_VERSION.is_empty() {
        return Err(report_effect_failed(
            "crab: EffectFailed: empty generator stage version: rebuild the workspace",
            Some(unit_key),
            report_fd,
        ));
    }
    Ok((pin, unit_key))
}

fn select_unforced_lane(
    initial_lane: u8,
    args: &[OsString],
    unit_key: UnitKey,
    store_root: Option<&Path>,
) -> u8 {
    if initial_lane != 0 || has_preclassified_emit(args) {
        return 1;
    }
    if let Some(root) = store_root {
        let store = Store::new(root.to_path_buf(), &HOST_PATH_CODEC);
        let key = RecordKey::new(RecordKind::Restart, unit_key.digest());
        if !store.lookup_restart(key, store::digest_of).is_empty() {
            return 1;
        }
    }
    0
}

/// Runs the compiler role for `args` and returns its exit status.
pub fn run(args: &[OsString]) -> u8 {
    if let Some(status) = version_status(args) {
        return status;
    }
    if needs_reexec() {
        return reexec(args);
    }
    let report_fd = std::env::var("CRABINARY_REPORT_FD")
        .ok()
        .and_then(|value| value.parse::<c_int>().ok())
        .unwrap_or(-1);
    let (pin, unit_key) = match load_pin_and_unit_key(args, report_fd) {
        Ok(pair) => pair,
        Err(status) => return status,
    };
    let (initial_lane, forced, candidate_views) = match prepare_launch(Some(unit_key), report_fd) {
        Ok(launch) => launch,
        Err(status) => return status,
    };
    let adapter = match load_adapter(unit_key, report_fd) {
        Ok(adapter) => adapter,
        Err(status) => return status,
    };
    execute_role(
        args,
        pin,
        unit_key,
        report_fd,
        (initial_lane, forced, candidate_views),
        &adapter,
    )
}

fn execute_role(
    args: &[OsString],
    pin: Pin,
    unit_key: UnitKey,
    report_fd: c_int,
    launch: Launch,
    adapter: &Adapter,
) -> u8 {
    let (initial_lane, forced, candidate_views) = launch;
    let no_store = std::env::var_os("CRABINARY_ADAPTER_COPY").is_some();
    let store_root = (!forced && !no_store)
        .then(platform::fs::store_directory)
        .flatten();
    let lane = if forced {
        initial_lane
    } else {
        select_unforced_lane(initial_lane, args, unit_key, store_root.as_deref())
    };
    let authority = match candidate_views {
        Some(views) => AuthorityView::Candidate(views),
        None => AuthorityView::Grants(crate::live_grants_for_target(pin, &target_of(args))),
    };
    let mut state = RoleState::new(pin, unit_key, authority, store_root.clone());
    let full_args = invocation_args(args);
    let (exit_code, captured_stderr) = adapter.invoke_role(&full_args, lane, &mut state, report_fd);
    let ctx = ReportContext {
        args,
        lane,
        forced,
        no_store,
        report_fd,
        store_root,
    };
    finish(&ctx, &mut state, exit_code, &captured_stderr)
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};

    use receipt::lane::GenerationLane;

    use super::{
        INVALID_FORCE_LANE, LaunchPlan, UNFORCED_CANDIDATE_FD, classify_launch,
        forced_reference_lane, has_preclassified_emit,
    };

    #[test]
    fn unforced_launches_select_product_or_restart_reference_lane() {
        check_unforced_launches_select_product_or_restart_reference_lane();
    }

    fn check_unforced_launches_select_product_or_restart_reference_lane() {
        let empty = OsStr::new("");
        let missed = OsStr::new("generate.core");
        assert_eq!(
            classify_launch(None, None, None),
            Ok(LaunchPlan::Unforced(0))
        );
        assert_eq!(
            classify_launch(None, None, Some(empty)),
            Ok(LaunchPlan::Unforced(0))
        );
        assert_eq!(
            classify_launch(None, None, Some(missed)),
            Ok(LaunchPlan::Unforced(1))
        );
    }

    #[test]
    fn unforced_launches_reject_a_candidate_descriptor() {
        check_unforced_launches_reject_a_candidate_descriptor();
    }

    fn check_unforced_launches_reject_a_candidate_descriptor() {
        let fd = OsStr::new("0");
        assert_eq!(
            classify_launch(None, Some(fd), None),
            Err(UNFORCED_CANDIDATE_FD)
        );
    }

    #[test]
    fn forced_launches_classify_known_lanes_and_descriptors() {
        check_forced_launches_classify_known_lanes_and_descriptors();
    }

    fn check_forced_launches_classify_known_lanes_and_descriptors() {
        let fd = OsStr::new("0");
        let product = OsStr::new("ProductCode");
        let reference = OsStr::new("ReferenceCode");
        let product_plan = LaunchPlan::ForcedCandidate(0, GenerationLane::ProductCode);
        let reference_plan = LaunchPlan::ForcedCandidate(1, forced_reference_lane().unwrap());
        assert_eq!(classify_launch(Some(product), None, None), Ok(product_plan));
        assert_eq!(
            classify_launch(Some(reference), None, None),
            Ok(LaunchPlan::ForcedReference)
        );
        assert_eq!(
            classify_launch(Some(reference), Some(fd), None),
            Ok(reference_plan)
        );
        assert_eq!(
            classify_launch(Some(OsStr::new("")), None, None),
            Err(INVALID_FORCE_LANE)
        );
        assert_eq!(
            classify_launch(Some(OsStr::new("bad")), None, None),
            Err(INVALID_FORCE_LANE)
        );
    }

    #[test]
    fn reference_only_emit_kinds_are_preclassified() {
        check_reference_only_emit_kinds_are_preclassified();
    }

    fn check_reference_only_emit_kinds_are_preclassified() {
        assert!(!has_preclassified_emit(&[OsString::from(
            "--emit=link,dep-info"
        )]));
        assert!(has_preclassified_emit(&[OsString::from("--emit=llvm-ir")]));
        assert!(has_preclassified_emit(&[
            OsString::from("--emit"),
            OsString::from("metadata,obj")
        ]));
    }
}
