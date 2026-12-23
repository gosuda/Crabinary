use std::path::Path;
use std::process::Command;

use receipt::digest::Digest;

use super::{Manifest, Population};
use crate::fixture::{Scratch, case, population};

const CAPABILITY: &str = "syntax.fixture";

fn write_manifest(scratch: &Scratch, cases: &[String]) {
    scratch.write(
        "manifest.json",
        &format!(r#"{{"cases":[{}]}}"#, cases.join(",")),
    );
}

fn load(scratch: &Scratch) -> Manifest {
    Manifest::load(&scratch.path().join("manifest.json")).unwrap()
}

#[test]
fn a_changed_case_byte_is_refused() {
    check_a_changed_case_byte_is_refused();
}

fn check_a_changed_case_byte_is_refused() {
    let scratch = Scratch::new();
    let record = case(&scratch, "", "generated/1.rs", CAPABILITY);
    write_manifest(&scratch, &[record]);
    let old = load(&scratch).digest;
    scratch.write("generated/1.rs", "generated/1.rS");
    let refused = Manifest::load(&scratch.path().join("manifest.json")).unwrap_err();
    assert_eq!(refused.code, 2);
    assert!(
        refused.message.contains("case generated/1.rs"),
        "{}",
        refused.message
    );
    let corrected = case(&scratch, "", "generated/1.rs", CAPABILITY).replace(
        &Digest::of(b"generated/1.rs").to_hex(),
        &Digest::of(b"changed").to_hex(),
    );
    scratch.write("generated/1.rs", "changed");
    write_manifest(&scratch, &[corrected]);
    assert_ne!(load(&scratch).digest, old);
}

#[test]
fn changed_journal_bytes_are_refused() {
    check_changed_journal_bytes_are_refused();
}

fn check_changed_journal_bytes_are_refused() {
    let scratch = Scratch::new();
    let digest = scratch.write("journal/crates.json", "[]").to_hex();
    scratch.write(
        "manifest.json",
        &format!(r#"{{"cases":[],"journals":{{"crates":"{digest}"}}}}"#),
    );
    load(&scratch);
    scratch.write("journal/crates.json", "[ ]");
    assert!(Manifest::load(&scratch.path().join("manifest.json")).is_err());
}

fn reconciled(listed: &[&str], named: &[&str]) -> (u8, String) {
    let scratch = Scratch::new();
    let records: Vec<String> = listed
        .iter()
        .map(|id| case(&scratch, "", id, CAPABILITY))
        .collect();
    write_manifest(&scratch, &records);
    scratch.write("syntax.fixture.json", &population(CAPABILITY, named));
    let population = Population::load(&scratch.path().join("syntax.fixture.json")).unwrap();
    let failure = population.reconcile(&load(&scratch)).unwrap_err();
    (failure.code, failure.message)
}

#[test]
fn an_unlisted_population_case_is_refused_by_name() {
    check_an_unlisted_population_case_is_refused_by_name();
}

fn check_an_unlisted_population_case_is_refused_by_name() {
    let (code, message) = reconciled(&["generated/1.rs"], &["generated/1.rs", "generated/2.rs"]);
    assert_eq!(code, 2);
    assert!(message.contains("generated/2.rs"), "{message}");
}

#[test]
fn a_case_missing_from_the_population_is_a_named_difference() {
    check_a_case_missing_from_the_population_is_a_named_difference();
}

fn check_a_case_missing_from_the_population_is_a_named_difference() {
    let (code, message) = reconciled(&["generated/1.rs", "generated/2.rs"], &["generated/1.rs"]);
    assert_eq!(code, 1);
    assert!(message.contains("missing case generated/2.rs"), "{message}");
}

fn jq_digest(path: &Path) -> String {
    let script = "jq -jcS . \"$0\" | sha256sum";
    let output = Command::new("sh").args(["-c", script]).arg(path).output();
    let output = output.unwrap().stdout;
    String::from_utf8_lossy(&output[..64]).into_owned()
}

#[test]
fn the_population_digest_is_that_of_the_jq_bytes() {
    check_the_population_digest_is_that_of_the_jq_bytes();
}

fn check_the_population_digest_is_that_of_the_jq_bytes() {
    let path =
        Path::new(env!("CARGO_MANIFEST_DIR")).join("cases/population_digest/generate.core.json");
    let population = Population::load(&path).unwrap();
    assert_eq!(population.digest.to_hex(), jq_digest(&path));
}

#[test]
fn the_corpus_digest_is_that_of_the_jq_bytes() {
    check_the_corpus_digest_is_that_of_the_jq_bytes();
}

fn check_the_corpus_digest_is_that_of_the_jq_bytes() {
    let path = Path::new(env!("CARGO_MANIFEST_DIR")).join("corpus/manifest.json");
    let manifest = Manifest::load(&path).unwrap();
    assert_eq!(manifest.digest.to_hex(), jq_digest(&path));
}
