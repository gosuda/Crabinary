use std::ffi::OsString;
use std::path::Path;

use super::{CommandRequest, RequestDigest};
use crate::digest::Digest;
use crate::keys::Pin;

/// The `sha256sum` of the canonical object, written by hand.
const BUILD: &str = "c0ed52150a4fd1c31836185802dddb022ce756df658fa79b6509f8577fef967d";
const TEST: &str = "a333d25f592da2cb53f81bc27c01d97fc58175823ff652c016aef34508d18de3";
const FMT: &str = "0f730307f2bb623c5873e892a5a920389a30fee7e6ca217f1cb7f66620941b46";

fn request<'a>(command: &'a str, profile: &'a str, args: &'a [OsString]) -> CommandRequest<'a> {
    CommandRequest {
        command,
        args,
        cwd: Path::new("/w"),
        workspace: Path::new("/w"),
        target_dir: Path::new("/w/target"),
        profile,
        pin: Pin::new(Digest::from_hex(&"0".repeat(64)).unwrap()),
    }
}

fn hex_of(request: &CommandRequest<'_>) -> String {
    RequestDigest::of(request).unwrap().digest().to_hex()
}

#[test]
fn matches_the_frozen_vectors() {
    check_matches_the_frozen_vectors();
}

fn check_matches_the_frozen_vectors() {
    assert_eq!(hex_of(&request("build", "dev", &[])), BUILD);
    assert_eq!(hex_of(&request("test", "dev", &[])), TEST);
    assert_eq!(hex_of(&request("fmt", "", &[])), FMT);
}

#[test]
fn equivalent_concurrent_inputs_agree() {
    check_equivalent_concurrent_inputs_agree();
}

fn check_equivalent_concurrent_inputs_agree() {
    let digests = std::thread::scope(|scope| {
        let spawn = || scope.spawn(|| hex_of(&request("build", "dev", &[])));
        let handles = [spawn(), spawn(), spawn(), spawn()];
        handles.map(|handle| handle.join().unwrap())
    });
    assert!(digests.iter().all(|digest| digest == BUILD));
}

#[test]
fn each_change_alone_changes_the_digest() {
    check_each_change_alone_changes_the_digest();
}

fn check_each_change_alone_changes_the_digest() {
    let forward = [OsString::from("-p"), OsString::from("x")];
    let backward = [OsString::from("x"), OsString::from("-p")];
    let base = hex_of(&request("build", "dev", &forward));
    assert_ne!(hex_of(&request("check", "dev", &forward)), base);
    let moved = CommandRequest {
        workspace: Path::new("/v"),
        ..request("build", "dev", &forward)
    };
    assert_ne!(hex_of(&moved), base);
    assert_ne!(hex_of(&request("build", "dev", &backward)), base);
}

#[test]
fn normalizes_a_missing_suffix() {
    check_normalizes_a_missing_suffix();
}

fn check_normalizes_a_missing_suffix() {
    let dotted = CommandRequest {
        target_dir: Path::new("/w/missing/.././target"),
        ..request("build", "dev", &[])
    };
    assert_eq!(hex_of(&dotted), BUILD);
}
