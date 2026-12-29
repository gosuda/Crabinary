use std::collections::BTreeSet;
use std::path::Path;

use receipt::digest::Digest;

use super::{
    CARGO_COMMIT, CARGO_HEADER, RUSTC_COMMIT, RUSTC_HEADER, crates_keys, generated_keys,
    parse_version, require_exact, require_version,
};
use crate::fixture::Scratch;
use crate::manifest::{Manifest, s1_populations};

fn version_bytes(header: &str, commit: &str) -> Vec<u8> {
    format!("{header}\ncommit-hash: {commit}\nhost: x86_64-unknown-linux-gnu\nrelease: 1.101.0\n")
        .into_bytes()
}

#[test]
fn the_pinned_version_output_is_accepted() {
    check_the_pinned_version_output_is_accepted();
}

fn check_the_pinned_version_output_is_accepted() {
    let compiler_bytes = version_bytes(
        "rustc 1.101.0 (4fe83d837 2026-12-22)",
        "4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25",
    );
    let rustc = parse_version(&compiler_bytes, "rustc").unwrap();
    require_version("rustc", &rustc, RUSTC_HEADER, RUSTC_COMMIT).unwrap();
    let cargo_bytes = version_bytes(
        "cargo 1.101.0 (6b5fa4792 2026-12-16)",
        "6b5fa4792519f6f5da5af5cc67d7f00ae8170532",
    );
    let cargo = parse_version(&cargo_bytes, "cargo").unwrap();
    require_version("cargo", &cargo, CARGO_HEADER, CARGO_COMMIT).unwrap();
}

#[test]
fn a_changed_commit_hash_is_rejected() {
    check_a_changed_commit_hash_is_rejected();
}

fn check_a_changed_commit_hash_is_rejected() {
    let bytes = version_bytes(
        "rustc 1.101.0 (4fe83d837 2026-12-22)",
        "4fe83d8370000000000000000000000000000000",
    );
    let version = parse_version(&bytes, "rustc").unwrap();
    let refused = require_version("rustc", &version, RUSTC_HEADER, RUSTC_COMMIT).unwrap_err();
    assert_eq!(refused.code, 1);
    assert!(
        refused.message.contains("rustc commit-hash differs"),
        "{}",
        refused.message
    );
}

#[test]
fn a_changed_release_is_rejected() {
    check_a_changed_release_is_rejected();
}

fn check_a_changed_release_is_rejected() {
    let text = String::from_utf8(version_bytes(
        "cargo 1.101.0 (6b5fa4792 2026-12-16)",
        "6b5fa4792519f6f5da5af5cc67d7f00ae8170532",
    ))
    .unwrap()
    .replace("release: 1.101.0", "release: 1.100.1");
    let version = parse_version(text.as_bytes(), "cargo").unwrap();
    let refused = require_version("cargo", &version, CARGO_HEADER, CARGO_COMMIT).unwrap_err();
    assert_eq!(refused.code, 1);
    assert!(
        refused.message.contains("cargo release differs"),
        "{}",
        refused.message
    );
}

#[test]
fn a_journal_set_difference_names_both_sides() {
    check_a_journal_set_difference_names_both_sides();
}

fn check_a_journal_set_difference_names_both_sides() {
    let expected: BTreeSet<String> = ["generated/1.rs", "generated/2.rs"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let actual: BTreeSet<String> = ["generated/1.rs", "generated/3.rs"]
        .into_iter()
        .map(str::to_owned)
        .collect();
    let refused = require_exact("generated", &expected, &actual).unwrap_err();
    assert_eq!(refused.code, 1);
    assert!(
        refused.message.contains("missing generated/2.rs"),
        "{}",
        refused.message
    );
    assert!(
        refused.message.contains("extra generated/3.rs"),
        "{}",
        refused.message
    );
    require_exact("generated", &expected, &expected).unwrap();
}

#[test]
fn a_duplicate_journal_case_is_rejected() {
    check_a_duplicate_journal_case_is_rejected();
}

fn check_a_duplicate_journal_case_is_rejected() {
    let path = Path::new("journal/generated.json");
    let refused =
        generated_keys(path, br#"{"generated/1.rs":{},"generated/1.rs":{}}"#).unwrap_err();
    assert_eq!(refused.code, 2);
    assert!(
        refused.message.contains("duplicate case generated/1.rs"),
        "{}",
        refused.message
    );
    let refused = crates_keys(
        Path::new("journal/crates.json"),
        br#"{"cases":{"crates/a.crate":{},"crates/a.crate":{}}}"#,
    )
    .unwrap_err();
    assert!(
        refused.message.contains("duplicate case crates/a.crate"),
        "{}",
        refused.message
    );
}

#[test]
fn omitted_populations_are_not_required() {
    check_omitted_populations_are_not_required();
}

fn check_omitted_populations_are_not_required() {
    let scratch = Scratch::new();
    let digest = Digest::of(b"generated/1.rs").to_hex();
    let cargo_digest = Digest::of(b"cargo/1.rs").to_hex();
    scratch.write("generated/1.rs", "generated/1.rs");
    scratch.write("cargo/1.rs", "cargo/1.rs");
    scratch.write(
        "manifest.json",
        &format!(
            r#"{{"cases":[{{"capabilities":["generate.core","generate.debug-vars","generate.debug-vars-optimized","generate.inline-asm","generate.global-asm"],"digest":"{digest}","exclusion":null,"id":"generated/1.rs","kind":"generated","path":"generated/1.rs"}},{{"capabilities":["generate.tls"],"digest":"{cargo_digest}","exclusion":null,"id":"cargo/1.rs","kind":"cargo","path":"cargo/1.rs"}}]}}"#
        ),
    );
    let manifest = Manifest::load(&scratch.path().join("manifest.json")).unwrap();
    let required: Vec<String> = s1_populations(manifest.cases.values())
        .iter()
        .map(|capability| String::from(capability.clone()))
        .collect();
    assert_eq!(required, ["generate.core", "generate.tls"]);
}
