use instance::callback::{ReportMissRequest, VerifyReply, VerifyRequest};
use receipt::capability::generate_named_capability;
use receipt::digest::Digest;
use receipt::grant::{Binding, ExpectedBindings, Grant, GrantTable};
use receipt::keys::{Pin, UnitKey};

use super::{AuthorityView, CallbackOutcome, FailureKind, RoleCallbacks, RoleState};

fn authorized_role() -> RoleState {
    let digest = Digest::of(b"pin");
    let pin = Pin::new(digest);
    let binding = Binding::new(
        pin,
        platform::host::HOST_TRIPLE.into(),
        Digest::of(b"corpus"),
        Digest::of(b"population"),
        "1.0.0".into(),
        1,
    );
    let row = (generate_named_capability("core"), binding);
    let expected = ExpectedBindings::new([row.clone()]);
    let table = GrantTable::new([row]).to_vec().unwrap();
    let grants = Grant::parse(&table, &pin, &expected).unwrap();
    RoleState::new(
        pin,
        UnitKey::new(digest),
        AuthorityView::Grants(grants),
        None,
    )
}

fn check_allowed_reports() {
    let mut state = authorized_role();
    let capability = String::from("generate.core");
    let asked = VerifyRequest::UnitCapabilities {
        capabilities: vec![capability.clone()],
        outputs: Vec::new(),
        created_outputs: Vec::new(),
        standard_library: None,
        sources: Vec::new(),
    };
    assert_eq!(
        state.on_verify(&asked.encode_bytes()),
        CallbackOutcome::Ok(VerifyReply::CapabilitiesAccepted.encode_bytes())
    );
    assert!(state.take_failure().is_none());
    let refused = ReportMissRequest {
        capability,
        sources: Vec::new(),
        created_outputs: Vec::new(),
    };
    assert_eq!(
        state.on_report_miss(&refused.encode_bytes()),
        CallbackOutcome::Refuse(Vec::new())
    );
    let Some(FailureKind::Refused(cap)) = state.take_failure() else {
        panic!("an allowed refusal must be an effect failure, not a miss");
    };
    assert_eq!(cap, generate_named_capability("core"));
    assert_eq!(
        super::super::report::refusal_diagnostic(&cap),
        "crab: EffectFailed: product lowering refused allowed capability generate.core: check the effect receipt"
    );
}

#[test]
fn an_allowed_requirement_is_not_a_lowering_refusal() {
    check_allowed_reports();
}
