//! Capability detection for a forced `ReferenceCode` candidate replay
//! (D20, D51). The reference backend stays selected; before it generates,
//! the adapter asks the role about each capability the unit requires.
//!
//! A unit that needs no code generation requires no `generate.*` capability
//! (D22).

use std::collections::BTreeSet;

use instance::verify::verify;
use receipt::capability::{Capability, capability_for_generate_construct};
use rustc_middle::ty::TyCtxt;

use super::module::miss_request;
use super::{crate_instances, pin_from_sysroot, session_options, source_files};
use crate::detect::required_capabilities;
use crate::entry::{CallbackFns, invoke_callback};

/// Whether this process is a forced `ReferenceCode` candidate replay.
pub(super) fn forced_candidate() -> bool {
    let lane = std::env::var_os("CRABINARY_FORCE_LANE");
    let descriptor = std::env::var_os("CRABINARY_CANDIDATE_FD");
    lane.as_deref() == Some(std::ffi::OsStr::new("ReferenceCode"))
        && descriptor.as_deref() == Some(std::ffi::OsStr::new("0"))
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

/// Reports a failed detection as `generate.unknown`, which never has a
/// grant (D45), and ends the replay.
fn stop_unknown(fns: CallbackFns, sources: &[String]) -> bool {
    let unknown = capability_for_generate_construct("unknown");
    let _ = ask(fns, &unknown, sources);
    true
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
    let Some(instances) = crate_instances(tcx, pin) else {
        return stop_unknown(fns, &sources);
    };
    let mut required = BTreeSet::new();
    for raw in instances {
        let Ok((body, abis)) = verify(raw, &pin) else {
            return stop_unknown(fns, &sources);
        };
        required.extend(required_capabilities(&options, &[body], &[abis]));
    }
    for capability in required {
        match ask(fns, &capability, &sources) {
            Answer::Permitted => {}
            Answer::Missing | Answer::Invalid => return true,
        }
    }
    false
}
