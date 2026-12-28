//! Serialization round trip (S1 task 9): decode inverts encode, and the bytes
//! of an accepted input are the one form of its value.

use super::{arbitrary, seed};
use crate::key::{InstanceKey, KeyInputs, OptLevel, Options};
use crate::record::{DecodeError, RawInstance, canonical_bytes, decode, encode};
use proptest::prelude::*;
use proptest::sample::Index;
use receipt::digest::Digest;

fn check_round_trip(raw: &RawInstance) {
    let bytes = raw.encode();
    assert_eq!(RawInstance::decode(&bytes).as_ref(), Ok(raw));
}

fn check_truncation(raw: &RawInstance, cut: Index) {
    let bytes = raw.encode();
    let short = &bytes[..cut.index(bytes.len())];
    assert!(RawInstance::decode(short).is_err(), "{short:?}");
}

/// A changed byte either fails to decode or decodes to other bytes' value.
fn check_one_form(raw: &RawInstance, at: Index, byte: u8) {
    let mut bytes = raw.encode();
    let at = at.index(bytes.len());
    bytes[at] = byte;
    if let Ok(changed) = RawInstance::decode(&bytes) {
        assert_eq!(changed.encode(), bytes);
    }
}

fn check_trailing_byte() {
    let mut bytes = seed::raw().encode();
    bytes.push(0);
    assert_eq!(RawInstance::decode(&bytes), Err(DecodeError::Trailing));
}

fn options() -> Options {
    Options {
        debug_lines: true,
        enable_verifier: true,
        opt_level: OptLevel::Speed,
        regalloc_checker: true,
    }
}

fn key(raw: &RawInstance, generator: &str, options: Options) -> InstanceKey {
    let bytes = raw.encode();
    let (body, abis) = decode(&bytes, &raw.pin).expect("the seed decodes");
    assert_eq!(encode(&body, &abis, raw.pin), bytes);
    let inputs = KeyInputs {
        body: &body,
        abis: &abis,
        generator,
        options,
        pin: raw.pin,
    };
    let expected = InstanceKey::new(&inputs).expect("the key object is JSON");
    let (key, record) = InstanceKey::with_record(&inputs).expect("the paired encoding succeeds");
    assert_eq!(record, bytes);
    assert_eq!(key, expected);
    key
}

/// The key is the SHA-256 of the D53 canonical object with sorted keys.
fn check_instance_key_object() {
    let raw = seed::raw();
    let mut bytes = Vec::new();
    canonical_bytes(&raw.body, &raw.abis, &mut bytes);
    let object = format!(
        r#"{{"body":"{}","generator":"a\"\u007f","options":{{"debug_lines":true,"enable_verifier":true,"opt_level":"speed","regalloc_checker":true}},"pin":"{}"}}"#,
        Digest::of(&bytes).to_hex(),
        raw.pin.digest().to_hex(),
    );
    let key = key(&raw, "a\"\u{7f}", options());
    assert_eq!(key.digest(), Digest::of(object.as_bytes()), "{object}");
}

/// Equal inputs give one key; each input changes it.
fn check_instance_key() {
    let raw = seed::raw();
    let base = key(&raw, "0.1.0", options());
    assert_eq!(key(&seed::raw(), "0.1.0", options()), base);
    let mut renamed = seed::raw();
    renamed.body.symbol.push('x');
    let mut moved_dir = seed::raw();
    moved_dir.body.comp_dir.push_str("/sub");
    let mut changed_abi = seed::raw();
    changed_abi.abis.0[0].can_unwind = false;
    let other_options = Options {
        opt_level: OptLevel::None,
        ..options()
    };
    let keys = [
        key(&renamed, "0.1.0", options()),
        key(&moved_dir, "0.1.0", options()),
        key(&changed_abi, "0.1.0", options()),
        key(&raw, "0.1.1", options()),
        key(&raw, "0.1.0", other_options),
    ];
    assert!(keys.iter().all(|other| *other != base), "{keys:?}");
}

#[test]
fn key_and_wire_agree_across_pins_and_body_sizes() {
    check_paired_records();
}

fn check_paired_records() {
    let mut raw = seed::raw();
    let first = key(&raw, "0.1.0", options());
    raw.pin = receipt::keys::Pin::new(Digest::of(b"other pin"));
    let second = key(&raw, "0.1.0", options());
    assert_ne!(first, second);
    raw.body.comp_dir.push_str(&"x".repeat(16_384));
    assert_ne!(second, key(&raw, "0.1.0", options()));
}

#[test]
fn rejects_trailing_byte() {
    check_trailing_byte();
}

#[test]
fn instance_key_hashes_the_canonical_object() {
    check_instance_key_object();
}

#[test]
fn instance_key_covers_each_input() {
    check_instance_key();
}

proptest! {
    #[test]
    fn prop_decode_inverts_encode(raw in arbitrary::raw_instance()) {
        check_round_trip(&raw);
    }

    #[test]
    fn prop_truncated_bytes_are_rejected(raw in arbitrary::raw_instance(), cut: Index) {
        check_truncation(&raw, cut);
    }

    #[test]
    fn prop_accepted_bytes_are_canonical(
        raw in arbitrary::raw_instance(),
        at: Index,
        byte: u8,
    ) {
        check_one_form(&raw, at, byte);
    }
}
