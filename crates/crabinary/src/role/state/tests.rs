use std::fs;

use instance::callback::{PublishInstanceRequest, ReadInstanceRequest};
use receipt::digest::Digest;
use receipt::keys::{Pin, UnitKey};
use store::Store;

use super::{AuthorityView, CallbackOutcome, HOST_PATH_CODEC, RoleCallbacks as _, RoleState};
use crate::receipt_auth::user_cache_subdir_name;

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
