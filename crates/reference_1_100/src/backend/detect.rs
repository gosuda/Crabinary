//! Capability detection for a forced `ReferenceCode` role
//! (D20, D51). The reference backend stays selected; before it generates,
//! the adapter asks the role about each capability the unit requires.
//!
//! A projection failure stops detection with the named capability of the
//! failing construct, or `generate.unknown` when no named capability
//! covers it (D45). A unit that needs no code generation requires no
//! `generate.*` capability (D22).

use std::collections::BTreeSet;

use instance::verify::verify;
use receipt::capability::{Capability, capability_for_generate_construct};
use rustc_middle::ty::TyCtxt;

use super::module::miss_request;
use super::{crate_instances, pin_from_sysroot, session_options, source_files};
use crate::detect::required_capabilities;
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

/// What the role answered about one capability. A callback returns 0 for
/// success, 1 for a typed refusal and 2 for an error (D24).
enum Answer {
    /// The callback returned 1: the capability is permitted and the role
    /// recorded no miss.
    Permitted,
    /// The callback returned 0: the role recorded the capability as a miss.
    Missing,
    /// The callback returned 2, or its reply was unusable.
    Invalid,
}

/// Asks the role about one required capability.
fn ask(fns: CallbackFns, capability: &Capability, sources: &[String]) -> Answer {
    let text = String::from(capability.clone());
    let request = miss_request(&text, sources);
    match invoke_callback(fns.report_miss, &request) {
        Ok(_) => Answer::Missing,
        Err(1) => Answer::Permitted,
        Err(_) => Answer::Invalid,
    }
}

/// Reports one capability the role did not permit and stops the replay.
/// A permitted capability ends nothing: the reference backend generates
/// the construct itself.
fn stop_for(fns: CallbackFns, capability: &Capability, sources: &[String]) -> bool {
    match ask(fns, capability, sources) {
        Answer::Permitted => false,
        Answer::Missing | Answer::Invalid => true,
    }
}

/// Detects the capabilities `tcx` requires. Returns `true` when the role
/// recorded a miss or the detection failed, which stops the session, and
/// `false` when the role permits every required capability.
pub(super) fn reference(tcx: TyCtxt<'_>, args: &[String], fns: CallbackFns) -> bool {
    let options = session_options(args.to_vec());
    if !options.needs_codegen {
        return false;
    }
    let pin = pin_from_sysroot(tcx.sess.early_sess.opts.sysroot.path());
    let sources = source_files(tcx);
    let instances = match crate_instances(tcx, pin) {
        Ok(instances) => instances,
        Err(error) => {
            return stop_for(fns, &error.capability(), &sources);
        }
    };
    let mut required = BTreeSet::new();
    for raw in instances {
        let Ok((body, abis)) = verify(raw, &pin) else {
            return stop_for(fns, &capability_for_generate_construct("unknown"), &sources);
        };
        required.extend(required_capabilities(&options, &[(body, abis)]));
    }
    for capability in required {
        match ask(fns, &capability, &sources) {
            Answer::Permitted => {}
            Answer::Missing | Answer::Invalid => return true,
        }
    }
    false
}
