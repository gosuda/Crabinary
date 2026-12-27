//! Whole-unit capability detection for both forced reference and product generation
//! (D20, D51). The reference backend stays selected; before it generates,
//! the adapter asks the role about each capability the unit requires.
//!
//! A projection failure contributes its capability to reference detection
//! but prevents product lowering of the entire unit (D45). Metadata-only
//! units require no generation capabilities (D22).

use instance::abi::AbiRecords;
use instance::record::InstanceBody;
use instance::verify::verify;
use receipt::capability::{Capability, capability_for_generate_construct};
use receipt::digest::Digest;
use receipt::keys::Pin;
use rustc_middle::ty::TyCtxt;
use rustc_span::fatal_error::FatalError;

use super::module::{Report, miss_request, raise_miss};
use super::{crate_instances, session_options, source_files};
use crate::detect::{SessionOptions, unit_capabilities};
use crate::entry::{CallbackFns, invoke_callback};

/// Whether this process is a forced `ReferenceCode` role, with its candidate
/// descriptor or without one (D51). An absent descriptor selects the
/// ordinary grant view; the role rejects any value other than `0` before
/// analysis.
pub(super) fn forced_reference() -> bool {
    let lane = std::env::var_os("CRABINARY_FORCE_LANE");
    let descriptor = std::env::var_os("CRABINARY_CANDIDATE_FD");
    lane.as_deref() == Some(std::ffi::OsStr::new("ReferenceCode"))
        && descriptor.is_none_or(|value| value == "0")
}

pub(super) struct VerifiedUnit {
    pub pin: Pin,
    pub instances: Vec<(InstanceBody, AbiRecords)>,
    pub required: Vec<Capability>,
}

fn verified_unit(
    tcx: TyCtxt<'_>,
    options: &SessionOptions,
) -> Result<VerifiedUnit, (Capability, Vec<Capability>)> {
    let version = include_bytes!(concat!(env!("OUT_DIR"), "/rustc-vV"));
    let pin = Pin::new(Digest::of(version));
    let mut unit = crate_instances(tcx, pin);
    let mut instances = Vec::with_capacity(unit.instances.len());
    for raw in std::mem::take(&mut unit.instances) {
        match verify(raw, &pin) {
            Ok(pair) => instances.push(pair),
            Err(_) => unit.refuse(capability_for_generate_construct("unknown")),
        }
    }
    let required = unit_capabilities(options, &instances, unit.required);
    if let Some(refusal) = unit.refusal {
        return Err((refusal, required));
    }
    Ok(VerifiedUnit {
        pin,
        instances,
        required,
    })
}

pub(super) fn product(tcx: TyCtxt<'_>, options: &SessionOptions, fns: CallbackFns) -> VerifiedUnit {
    let (refusal, required) = match verified_unit(tcx, options) {
        Ok(unit) => return unit,
        Err(rejected) => rejected,
    };
    if stop_for_requirements(tcx, fns, required) {
        FatalError.raise();
    }
    raise_miss(tcx, fns, &String::from(refusal))
}

/// The role returns 1 only for a permitted requirement. A miss or error stops this unit.
fn stop_for(fns: CallbackFns, capability: Capability, sources: &[String]) -> bool {
    let request = miss_request(Report::Required, &String::from(capability), sources);
    !matches!(invoke_callback(fns.report_miss, &request), Err(1))
}

/// Detects the capabilities `tcx` requires. Returns `true` when the role
/// recorded a miss or the detection failed, which stops the session, and
/// `false` when the role permits every required capability.
pub(super) fn reference(tcx: TyCtxt<'_>, args: &[String], fns: CallbackFns) -> bool {
    let options = session_options(args.to_vec());
    if !options.needs_codegen {
        return false;
    }
    let required =
        verified_unit(tcx, &options).map_or_else(|(_, required)| required, |unit| unit.required);
    stop_for_requirements(tcx, fns, required)
}

pub(super) fn stop_for_requirements(
    tcx: TyCtxt<'_>,
    fns: CallbackFns,
    required: Vec<Capability>,
) -> bool {
    let sources = source_files(tcx);
    required
        .into_iter()
        .any(|capability| stop_for(fns, capability, &sources))
}
