//! What one capability reported by the adapter means for the attempt (D51).

use receipt::capability::Capability;

use super::{RoleState, sources_of_files, wire::Report};

/// A generator miss supplies the capability; the adapter supplies the session files.
/// A requirement asks for permission. A refusal of a permitted operation is an error.
pub(super) fn record_report(
    state_value: &mut RoleState,
    kind: Report,
    capability: Capability,
    sources: &[String],
) -> bool {
    if state_value.crash.is_some() || state_value.error.is_some() {
        return false;
    }
    if state_value.miss.is_none() && state_value.allowed.contains(&capability) {
        if kind == Report::Refused {
            let name = String::from(capability);
            state_value.error = Some(format!(
                "product lowering refused allowed capability {name}"
            ));
            state_value.error_name = Some("EffectFailed");
        }
        return false;
    }
    state_value.miss.get_or_insert(capability);
    state_value.sources = sources_of_files(sources);
    true
}

#[cfg(test)]
mod tests {
    use std::collections::BTreeSet;
    use std::ffi::c_int;
    use std::ptr::null_mut;

    use receipt::capability::Capability;

    use super::super::{Outcome, RoleState, install, outcome, report_miss_callback};

    const CAPABILITY: &str = "generate.core";

    fn report_with(operation: u8) -> (c_int, Outcome) {
        install(RoleState {
            allowed: BTreeSet::from_iter(CAPABILITY.parse::<Capability>()),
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
        let mut request = vec![operation];
        request.extend_from_slice(&13_u32.to_le_bytes());
        request.extend_from_slice(CAPABILITY.as_bytes());
        request.extend_from_slice(&0_u32.to_le_bytes());
        let code = report_miss_callback(null_mut(), request.as_ptr(), request.len(), null_mut());
        (code, outcome())
    }

    fn check_allowed_reports() {
        let (code, refused) = report_with(b'!');
        assert_eq!(code, 1);
        assert!(refused.miss.is_none());
        assert_eq!(refused.error_name, Some("EffectFailed"));
        assert_eq!(
            refused.error.as_deref(),
            Some("product lowering refused allowed capability generate.core")
        );
        let (code, asked) = report_with(b'?');
        assert_eq!(code, 1);
        assert_eq!(asked.error, None);
    }

    #[test]
    fn an_allowed_requirement_is_not_a_lowering_refusal() {
        check_allowed_reports();
    }
}
