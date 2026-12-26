//! What one capability reported by the adapter means for the attempt (D51).

use receipt::capability::Capability;

use super::{RoleState, sources_of_files};

/// Records one reported capability. Returns `false` when the role permits
/// it, so no miss exists. The reference lane reports a permitted capability
/// to ask about it (D20). The product lane reports one only to stop its
/// lowering, so there it becomes the typed error of the attempt.
pub(super) fn record_report(
    state_value: &mut RoleState,
    capability: Capability,
    sources: &[String],
) -> bool {
    if state_value.allowed.contains(&capability) {
        if state_value.product_lane {
            record_refusal(state_value, capability);
        }
        return false;
    }
    if state_value.crash.is_none() && state_value.miss.is_none() {
        state_value.miss = Some(capability);
        state_value.sources = sources_of_files(sources);
    }
    true
}

/// Names the refused capability, unless the attempt already has a cause.
fn record_refusal(state_value: &mut RoleState, capability: Capability) {
    if state_value.error.is_some() || state_value.miss.is_some() || state_value.crash.is_some() {
        return;
    }
    let name = String::from(capability);
    state_value.error = Some(format!(
        "product lowering refused allowed capability {name}"
    ));
    state_value.error_name = Some("EffectFailed");
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ffi::c_int;
    use std::ptr::null_mut;

    use receipt::capability::Capability;

    use super::super::{Outcome, RoleState, install, outcome, report_miss_callback};

    const CAPABILITY: &str = "generate.core";

    fn report_with(product_lane: bool) -> (c_int, Outcome) {
        install(RoleState {
            allowed: BTreeSet::from_iter(CAPABILITY.parse::<Capability>()),
            product_lane,
            miss: None,
            error: None,
            sources: Vec::new(),
            grants: Vec::new(),
            used: Vec::new(),
            crash: None,
            pending: None,
            error_name: None,
            reply: Vec::new(),
        });
        let mut request = Vec::new();
        request.extend_from_slice(&13_u32.to_le_bytes());
        request.extend_from_slice(CAPABILITY.as_bytes());
        request.extend_from_slice(&0_u32.to_le_bytes());
        let code = report_miss_callback(null_mut(), request.as_ptr(), request.len(), null_mut());
        (code, outcome())
    }

    fn report_in_product_lane() -> (c_int, Outcome) {
        report_with(true)
    }

    fn report_in_reference_lane() -> (c_int, Outcome) {
        report_with(false)
    }

    fn check_allowed_reports() {
        let (code, refused) = report_in_product_lane();
        assert_eq!(code, 1);
        assert!(refused.miss.is_none());
        assert_eq!(refused.error_name, Some("EffectFailed"));
        assert_eq!(
            refused.error.as_deref(),
            Some("product lowering refused allowed capability generate.core")
        );
        let (code, asked) = report_in_reference_lane();
        assert_eq!(code, 1);
        assert_eq!(asked.error, None);
    }

    #[test]
    fn allowed_capability_is_an_error_only_when_the_product_lane_refuses_it() {
        check_allowed_reports();
    }
}
