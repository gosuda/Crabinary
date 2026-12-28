use std::collections::BTreeMap;
use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::canonical;
use receipt::capability::Capability;
use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding, Grant, GrantTable};
use receipt::keys::Pin;

use super::{CORPUS_DIGEST, PIN_DIGEST, binding_inputs, expected_bindings};

const CAPABILITY: &str = "generate.core";

struct Corpus(PathBuf);

impl Corpus {
    fn new(name: &str, epochs: &str) -> Corpus {
        let directory = format!("crabinary-binding-{name}-{}", std::process::id());
        let corpus = Corpus(std::env::temp_dir().join(directory));
        std::fs::create_dir_all(corpus.0.join("population")).unwrap();
        corpus.write("manifest.json", r#"{"cases":[]}"#);
        corpus.write("epochs.json", epochs);
        corpus.write("stage_versions.json", r#"{"generate":"0.1.0"}"#);
        corpus.write("population/generate.core.json", r#"{"cases":[]}"#);
        corpus
    }

    fn write(&self, name: &str, text: &str) {
        std::fs::write(self.0.join(name), text).unwrap();
    }

    fn grants(&self, binding: &Binding) -> usize {
        self.grants_on(binding, BOOTSTRAP_TARGET)
    }

    fn grants_on(&self, binding: &Binding, target: &str) -> usize {
        let inputs = binding_inputs::read(&self.0).unwrap();
        let generated = binding_inputs::bootstrap_rows(&inputs.rows, pin()).unwrap();
        let rows: Vec<_> = generated
            .iter()
            .map(|row| (row.0.as_str(), row.1, row.2.as_str(), row.3))
            .collect();
        let expected = expected_bindings(&rows, &[target]).unwrap();
        let rows = BTreeMap::from([(capability(), binding.clone())]);
        let table = GrantTable::new(rows).to_vec().unwrap();
        Grant::parse(&table, &pin(), &expected).unwrap().len()
    }
}

impl Drop for Corpus {
    fn drop(&mut self) {
        let _ = std::fs::remove_dir_all(&self.0);
    }
}

fn pin() -> Pin {
    Pin::new(Digest::from_hex(PIN_DIGEST).unwrap())
}

fn capability() -> Capability {
    CAPABILITY.parse().unwrap()
}

fn digest(json: &str) -> Digest {
    canonical::digest_json(json.as_bytes()).unwrap()
}

fn binding(corpus: &str, population: &str, version: &str, epoch: u64) -> Binding {
    let (corpus, population) = (digest(corpus), digest(population));
    Binding::new(
        pin(),
        BOOTSTRAP_TARGET.to_owned(),
        corpus,
        population,
        version.to_owned(),
        epoch,
    )
}

fn current() -> Binding {
    binding(r#"{"cases":[]}"#, r#"{"cases":[]}"#, "0.1.0", 1)
}

#[test]
fn an_absent_epoch_entry_gives_epoch_one_and_no_grant() {
    check_an_absent_epoch_entry_gives_epoch_one_and_no_grant();
}

fn check_an_absent_epoch_entry_gives_epoch_one_and_no_grant() {
    let corpus = Corpus::new("prospective", "{}");
    let inputs = binding_inputs::read(&corpus.0).unwrap();
    let generated = binding_inputs::bootstrap_rows(&inputs.rows, pin()).unwrap();
    let rows: Vec<_> = generated
        .iter()
        .map(|row| (row.0.as_str(), row.1, row.2.as_str(), row.3))
        .collect();
    let expected = expected_bindings(&rows, &[BOOTSTRAP_TARGET]).unwrap();
    assert_eq!(inputs.corpus, Some(digest(r#"{"cases":[]}"#)));
    assert_eq!(
        expected.get(&capability(), BOOTSTRAP_TARGET),
        Some((&current(), false))
    );
    assert_eq!(corpus.grants(&current()), 0);
    assert_eq!(std::fs::read(corpus.0.join("epochs.json")).unwrap(), b"{}");
}

#[test]
fn a_row_of_another_value_gets_no_grant() {
    check_a_row_of_another_value_gets_no_grant();
}

fn check_a_row_of_another_value_gets_no_grant() {
    let corpus = Corpus::new("values", r#"{"generate.core":1}"#);
    assert_eq!(corpus.grants(&current()), 1);
    let (same, other) = (r#"{"cases":[]}"#, r#"{"cases":[1]}"#);
    for stale in [
        binding(other, same, "0.1.0", 1),
        binding(same, other, "0.1.0", 1),
        binding(same, same, "0.2.0", 1),
        binding(same, same, "0.1.0", 2),
        Binding::new(
            pin(),
            "aarch64-unknown-linux-gnu".to_owned(),
            digest(same),
            digest(same),
            "0.1.0".to_owned(),
            1,
        ),
    ] {
        assert_eq!(corpus.grants(&stale), 0, "{stale:?}");
    }
}

#[test]
fn bootstrap_evidence_gives_no_authority_to_another_target() {
    check_bootstrap_evidence_gives_no_authority_to_another_target();
}

fn check_bootstrap_evidence_gives_no_authority_to_another_target() {
    let corpus = Corpus::new("targets", r#"{"generate.core":1}"#);
    let x86 = current();
    let arm = Binding::new(
        pin(),
        "aarch64-unknown-linux-gnu".to_owned(),
        digest(r#"{"cases":[]}"#),
        digest(r#"{"cases":[]}"#),
        "0.1.0".to_owned(),
        1,
    );
    assert_eq!(corpus.grants(&x86), 1);
    assert_eq!(corpus.grants(&arm), 0);
    assert_eq!(corpus.grants_on(&x86, "aarch64-unknown-linux-gnu"), 0);
    assert_eq!(corpus.grants_on(&arm, "aarch64-unknown-linux-gnu"), 0);
}

#[test]
fn a_changed_population_voids_the_old_row() {
    check_a_changed_population_voids_the_old_row();
}

fn check_a_changed_population_voids_the_old_row() {
    let corpus = Corpus::new("changed", r#"{"generate.core":1}"#);
    assert_eq!(corpus.grants(&current()), 1);
    corpus.write("population/generate.core.json", r#"{"cases":[1]}"#);
    assert_eq!(corpus.grants(&current()), 0);
}

fn jq_digest(path: &Path) -> String {
    let script = "jq -jcS . \"$0\" | sha256sum";
    let output = Command::new("sh").args(["-c", script]).arg(path).output();
    let output = output.unwrap().stdout;
    String::from_utf8_lossy(&output[..64]).into_owned()
}

#[test]
fn the_build_digests_are_those_of_the_jq_bytes() {
    check_the_build_digests_are_those_of_the_jq_bytes();
}

fn check_the_build_digests_are_those_of_the_jq_bytes() {
    let gate = Path::new(env!("CARGO_MANIFEST_DIR")).join("../gate");
    let fixture = gate.join("cases/population_digest/generate.core.json");
    let corpus = Corpus::new("fixture", "{}");
    let copy = corpus.0.join("population/generate.core.json");
    std::fs::copy(&fixture, copy).unwrap();
    let rows = binding_inputs::read(&corpus.0).unwrap().rows;
    let population = Digest::from_hex(&jq_digest(&fixture)).unwrap();
    assert_eq!(rows[0].1, digest(r#"{"cases":[]}"#));
    assert_eq!(rows[0].2, population);
    assert_eq!(rows[0].3, "0.1.0");
    assert_eq!(rows[0].4, 1);
    assert!(!rows[0].5);
    let manifest = jq_digest(&gate.join("corpus/manifest.json"));
    assert_eq!(CORPUS_DIGEST, Some(manifest.as_str()));
}
