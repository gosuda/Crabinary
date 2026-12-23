use receipt::digest::Digest;

use super::{Mode, Request, prepare};
use crate::fixture::{Scratch, case, population};

const OUTCOME: &str =
    r#"{"exit_status":0,"kind":"ok","lane":"ProductCode","panic":null,"stdout":""}"#;

/// Writes a fixture of `seeds` generated cases with equal outcomes below `directory`.
fn fixture(scratch: &Scratch, directory: &str, capability: &str, seeds: u64) {
    let digest = scratch
        .write(&format!("{directory}outcome.json"), OUTCOME)
        .to_hex();
    let ids: Vec<String> = (0..seeds)
        .map(|seed| format!("generated/{seed}.rs"))
        .collect();
    let cases: Vec<String> = ids
        .iter()
        .map(|id| case(scratch, directory, id, capability))
        .collect();
    let listed = format!(r#"{{"digest":"{digest}","path":"outcome.json"}}"#);
    let outcomes: Vec<String> = ids
        .iter()
        .map(|id| format!(r#""{id}":{{"candidate":{listed},"reference":{listed}}}"#))
        .collect();
    let manifest = format!(
        r#"{{"cases":[{}],"outcomes":{{{}}}}}"#,
        cases.join(","),
        outcomes.join(",")
    );
    scratch.write(&format!("{directory}manifest.json"), &manifest);
    let names: Vec<&str> = ids.iter().map(String::as_str).collect();
    let file = format!("{directory}population/{capability}.json");
    scratch.write(&file, &population(capability, &names));
}

fn request<'a>(scratch: &'a Scratch, directory: &str, capability: &str) -> Request<'a> {
    Request {
        root: scratch.path(),
        manifest: scratch.path().join(directory).join("manifest.json"),
        capability: capability.parse().unwrap(),
        mode: Mode::NoPromote,
        results: None,
    }
}

#[test]
fn a_generate_slice_takes_the_lowest_seeds_and_counts_the_population() {
    check_a_generate_slice_takes_the_lowest_seeds_and_counts_the_population();
}

fn check_a_generate_slice_takes_the_lowest_seeds_and_counts_the_population() {
    let scratch = Scratch::new();
    fixture(&scratch, "", "generate.core", 30);
    let request = request(&scratch, "", "generate.core");
    let prepared = prepare(&request).unwrap();
    let ran = |id: &str| prepared.pairs.iter().any(|pair| pair.id == id);
    assert!(ran("generated/23.rs") && !ran("generated/24.rs"));
    assert_eq!(
        prepared.lines(&request.capability),
        ["slice 24 of 30", "population below minimum: generate.core"]
    );
}

#[test]
fn outcomes_are_refused_for_the_shipped_corpus() {
    check_outcomes_are_refused_for_the_shipped_corpus();
}

fn check_outcomes_are_refused_for_the_shipped_corpus() {
    let scratch = Scratch::new();
    let directory = "crates/gate/corpus/";
    fixture(&scratch, directory, "syntax.fixture", 1);
    let failure = prepare(&request(&scratch, directory, "syntax.fixture")).unwrap_err();
    assert_eq!(failure.code, 2);
    assert!(
        failure.message.contains("fixture run"),
        "{}",
        failure.message
    );
}

#[test]
fn outcomes_are_refused_beside_the_shipped_table_from_any_root() {
    check_outcomes_are_refused_beside_the_shipped_table_from_any_root();
}

fn check_outcomes_are_refused_beside_the_shipped_table_from_any_root() {
    let scratch = Scratch::new();
    let directory = "crates/crabinary/";
    fixture(&scratch, directory, "syntax.fixture", 1);
    let root = scratch.path().join(directory);
    let request = Request {
        root: &root,
        ..request(&scratch, directory, "syntax.fixture")
    };
    let failure = prepare(&request).unwrap_err();
    assert_eq!(failure.code, 2);
    assert!(
        failure.message.contains("fixture run"),
        "{}",
        failure.message
    );
}

#[test]
fn a_changed_outcome_file_is_refused() {
    check_a_changed_outcome_file_is_refused();
}

fn check_a_changed_outcome_file_is_refused() {
    let scratch = Scratch::new();
    fixture(&scratch, "", "syntax.fixture", 1);
    let changed = OUTCOME.replace(":0,", ":1,");
    assert_ne!(
        scratch.write("outcome.json", &changed),
        Digest::of(OUTCOME.as_bytes())
    );
    let failure = prepare(&request(&scratch, "", "syntax.fixture")).unwrap_err();
    assert_eq!(failure.code, 2);
    assert!(
        failure.message.contains("outcome.json"),
        "{}",
        failure.message
    );
}
