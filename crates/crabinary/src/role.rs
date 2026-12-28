//! Compiler role loading, pre-analysis lane selection and execution (D24, D51).

mod abi;
mod adapter_io;
mod env;
mod report;
mod staging;
mod state;
mod unit_receipt;
mod wire_json;

pub mod loader;

use std::ffi::{OsStr, OsString, c_int};
use std::path::{Path, PathBuf};
use std::time::Instant;

use env::{invocation_args, needs_reexec, query_status, reexec, version_status};
use loader::Adapter;
use receipt::candidate::{CandidateView, decode_candidate};
use receipt::capability::{Capability, generate_named_capability};
use receipt::digest::Digest;
use receipt::keys::{Pin, UnitKey};
use receipt::lane::{GenerationLane, LaneReason};
use report::{ReportContext, finish, report_effect_failed, report_load_failure};
use state::{AuthorityView, HOST_PATH_CODEC, RoleState};
use store::{RecordKey, RecordKind, Store, s1_unit_key};
use unit_receipt::ReferenceOrigin;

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
        Some("ProductCode") => Ok(LaunchPlan::ForcedCandidate(0, GenerationLane::ProductCode)),
        Some("ReferenceCode") if candidate => {
            Ok(LaunchPlan::ForcedCandidate(1, forced_reference_lane()?))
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
    let plan = classify_launch(
        force_lane.as_deref(),
        candidate_fd.as_deref(),
        restart.as_deref(),
    )
    .map_err(|diagnostic| report_effect_failed(diagnostic, unit_key, report_fd))?;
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
        Adapter::load(platform::fs::store_directory().as_deref())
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

fn restart_capability() -> Capability {
    std::env::var("CRABINARY_RESTART")
        .ok()
        .and_then(|val| val.parse().ok())
        .unwrap_or_else(|| generate_named_capability("unknown"))
}

fn select_unforced_lane(
    initial_lane: u8,
    args: &[OsString],
    unit_key: UnitKey,
    store_root: Option<&Path>,
    authority_failed_closed: bool,
) -> (u8, ReferenceOrigin) {
    if initial_lane != 0 {
        return (1, ReferenceOrigin::Restart(restart_capability()));
    }
    if authority_failed_closed {
        return (1, ReferenceOrigin::AuthorityUnavailable);
    }
    if let Some(kind) = crate::compiler_1_101::preclassified_emit_kind(args) {
        return (1, ReferenceOrigin::Preclassified(kind));
    }
    if let Some(root) = store_root {
        let store = Store::new(root.to_path_buf(), &HOST_PATH_CODEC);
        let key = RecordKey::new(RecordKind::Restart, unit_key.digest());
        if let Some(first) = store.lookup_restart(key, store::digest_of).first() {
            return (
                1,
                ReferenceOrigin::PersistedMiss(first.capability().clone()),
            );
        }
    }
    (0, ReferenceOrigin::None)
}

/// Runs the compiler role for `args` and returns its exit status.
pub fn run(args: &[OsString]) -> u8 {
    if let Some(status) = version_status(args) {
        return status;
    }
    let expanded = staging::expand(args);
    let args = expanded.as_ref();
    if let Some(status) = query_status(args) {
        return status;
    }
    if needs_reexec() {
        return reexec(args);
    }
    let report_fd = std::env::var("CRABINARY_REPORT_FD")
        .ok()
        .and_then(|value| value.parse::<c_int>().ok())
        .unwrap_or(-1);
    let Ok((pin, unit_key)) = load_pin_and_unit_key(args, report_fd) else {
        return 101;
    };
    let Ok(launch) = prepare_launch(Some(unit_key), report_fd) else {
        return 101;
    };
    let Ok(adapter) = load_adapter(unit_key, report_fd) else {
        return 101;
    };
    let started = Instant::now();
    let forced = launch.1;
    let no_store = std::env::var_os("CRABINARY_ADAPTER_COPY").is_some();
    let store_root = (!forced && !no_store)
        .then(platform::fs::store_directory)
        .flatten();
    let (authority, lane, origin) =
        resolve_authority_and_lane(args, pin, unit_key, launch, store_root.as_deref());
    let mut state = RoleState::new(pin, unit_key, authority, store_root.clone());
    let staged = match (forced, lane, report_fd) {
        _ if staging::stdout_query(args) => Ok(None),
        (true, _, _) => staging::Staging::forced(args).map(Some),
        (false, 0, ..0) if crate::compiler_1_101::needs_codegen(args) => {
            staging::Staging::new(args).map(Some)
        }
        _ => Ok(None),
    };
    let Ok(staging) = staged else {
        return report_effect_failed(
            "crab: EffectFailed: effect failed: check the effect receipt",
            Some(unit_key),
            report_fd,
        );
    };
    let compiler_args = staging
        .as_ref()
        .map_or(args, |attempt| attempt.args.as_slice());
    let result = adapter.invoke_role(&invocation_args(compiler_args), lane, &mut state, report_fd);
    let elapsed_us = u64::try_from(started.elapsed().as_micros()).unwrap_or(u64::MAX);
    let ctx = ReportContext {
        args,
        pin,
        lane,
        origin,
        forced,
        report_fd,
        store_root,
        elapsed_us,
    };
    finish(&ctx, &mut state, result, staging)
}

fn resolve_authority_and_lane(
    args: &[OsString],
    pin: Pin,
    unit_key: UnitKey,
    launch: Launch,
    store_root: Option<&Path>,
) -> (AuthorityView, u8, ReferenceOrigin) {
    let (initial_lane, forced, candidate_views) = launch;
    let (authority, failed_closed) = if let Some(views) = candidate_views {
        (AuthorityView::Candidate(views), false)
    } else {
        let target = crate::compiler_1_101::target_triple(args);
        let (grants, closed) = crate::live_grants_lookup_for_target(pin, &target);
        (AuthorityView::Grants(grants), closed)
    };
    if forced {
        return (authority, initial_lane, ReferenceOrigin::None);
    }
    let (lane, origin) =
        select_unforced_lane(initial_lane, args, unit_key, store_root, failed_closed);
    (authority, lane, origin)
}

#[cfg(test)]
mod tests {
    use std::ffi::{OsStr, OsString};

    use receipt::lane::GenerationLane;

    use super::{
        INVALID_FORCE_LANE, LaunchPlan, UNFORCED_CANDIDATE_FD, classify_launch,
        forced_reference_lane,
    };
    use crate::compiler_1_101::preclassified_emit_kind;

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
        assert_eq!(
            classify_launch(None, Some(OsStr::new("0")), None),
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
        assert!(preclassified_emit_kind(&[OsString::from("--emit=link,dep-info")]).is_none());
        assert_eq!(
            preclassified_emit_kind(&[OsString::from("--emit=llvm-ir")]),
            Some("llvm-ir")
        );
        assert_eq!(
            preclassified_emit_kind(&[OsString::from("--emit"), OsString::from("metadata,obj")]),
            Some("obj")
        );
    }
}
