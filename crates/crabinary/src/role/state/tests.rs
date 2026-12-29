use std::fs;

use instance::callback::{
    PublishInstanceRequest, ReadInstanceRequest, ReportMissRequest, VerifyReply, VerifyRequest,
};
use receipt::capability::generate_named_capability;
use receipt::digest::Digest;
use receipt::grant::{Binding, ExpectedBindings, Grant, GrantTable};
use receipt::keys::{Pin, UnitKey};
use store::Store;

use super::{
    AuthorityView, CallbackOutcome, FailureKind, HOST_PATH_CODEC, RoleCallbacks as _, RoleState,
};
use crate::receipt_auth::user_cache_subdir_name;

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

fn make_state(store: std::path::PathBuf) -> RoleState {
    let pin = Pin::new(Digest::of(b"pin"));
    let unit = UnitKey::new(Digest::of(b"unit"));
    RoleState::new(pin, unit, AuthorityView::Grants(Vec::new()), Some(store))
}

fn check_role_state_callbacks_reject_peer_unkeyed_and_foreign_key_objects() {
    let dir = std::env::temp_dir().join(format!(
        "crab-role-inst-auth-{}",
        platform::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir).unwrap();
    let digest = Digest::of(b"deterministic-instance-key");
    let hex = digest.to_hex();
    Store::new(dir.clone(), &HOST_PATH_CODEC)
        .publish_instance(digest, b"attacker-root-object")
        .unwrap();
    let read_pkt = ReadInstanceRequest {
        instance_key: hex.clone(),
    }
    .encode_bytes();
    let mut reader = make_state(dir.clone());
    assert!(matches!(
        reader.on_read_instance(&read_pkt),
        CallbackOutcome::Refuse(_)
    ));
    let pub_pkt = PublishInstanceRequest {
        instance_key: hex.clone(),
        object_bytes: b"legitimate-object".to_vec(),
    }
    .encode_bytes();
    let mut writer = make_state(dir.clone());
    assert!(matches!(
        writer.on_publish_instance(&pub_pkt),
        CallbackOutcome::Ok(_)
    ));
    let mut hit_reader = make_state(dir.clone());
    assert!(matches!(
        hit_reader.on_read_instance(&read_pkt),
        CallbackOutcome::Ok(ref bytes) if bytes == b"legitimate-object"
    ));
    assert_eq!(hit_reader.store_hits(), &[digest]);
    let unkeyed = fs::read(dir.join("instance").join(&hex)).unwrap();
    let cached_path = dir
        .join(user_cache_subdir_name())
        .join("instance")
        .join(&hex);
    fs::write(&cached_path, &unkeyed).unwrap();
    let mut tampered_reader = make_state(dir.clone());
    assert!(matches!(
        tampered_reader.on_read_instance(&read_pkt),
        CallbackOutcome::Refuse(_)
    ));
    let _ = fs::remove_dir_all(&dir);
}

#[test]
fn role_state_callbacks_reject_peer_unkeyed_and_foreign_key_objects() {
    check_role_state_callbacks_reject_peer_unkeyed_and_foreign_key_objects();
}
