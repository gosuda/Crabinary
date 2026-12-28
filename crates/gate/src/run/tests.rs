use receipt::digest::Digest;
use receipt::grant::{BOOTSTRAP_TARGET, Binding, GrantTable};
use receipt::keys::Pin;

use super::{
    Lane, Mode, Outcome, OutcomeKind, Pair, Request, committed_binding, judge, prepare,
    reduce_groups,
};
use crate::failure::Failure;
use crate::fixture::{Scratch, case, population};
use crate::generate::execution::{Candidate, permitted_for_case};
use crate::generate::generated;

const OUTCOME: &str =
    r#"{"exit_status":0,"kind":"ok","lane":"ProductCode","panic":null,"stdout":""}"#;

/// Writes a fixture of `seeds` generated cases with equal outcomes below `directory`.
fn fixture(scratch: &Scratch, directory: &str, capability: &str, seeds: u64) {
    let digest = scratch
        .write(&format!("{directory}outcome.json"), OUTCOME)
        .to_hex();
    let reference_digest = scratch
        .write(
            &format!("{directory}reference.json"),
            &OUTCOME.replace("ProductCode", "ReferenceCode"),
        )
        .to_hex();
    let ids: Vec<String> = (0..seeds)
        .map(|seed| format!("generated/{seed}.rs"))
        .collect();
    let cases: Vec<String> = ids
        .iter()
        .map(|id| case(scratch, directory, id, capability))
        .collect();
    let listed = format!(r#"{{"digest":"{digest}","path":"outcome.json"}}"#);
    let reference = format!(r#"{{"digest":"{reference_digest}","path":"reference.json"}}"#);
    let outcomes: Vec<String> = ids
        .iter()
        .map(|id| format!(r#""{id}":{{"candidate":{listed},"reference":{reference}}}"#))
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
fn a_manifest_aliased_at_the_shipped_location_is_refused() {
    check_a_manifest_aliased_at_the_shipped_location_is_refused();
}

fn check_a_manifest_aliased_at_the_shipped_location_is_refused() {
    let scratch = Scratch::new();
    fixture(&scratch, "", "syntax.fixture", 1);
    let shipped = scratch.path().join("crates/gate");
    std::fs::create_dir_all(&shipped).unwrap();
    platform::fs::symlink(scratch.path(), &shipped.join("corpus")).unwrap();
    let request = Request {
        manifest: shipped.join("corpus/manifest.json"),
        ..request(&scratch, "", "syntax.fixture")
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

fn pair(id: &str, stdout: &str) -> Pair {
    Pair {
        id: id.to_string(),
        candidate: Outcome {
            exit_status: 0,
            kind: OutcomeKind::Ok,
            lane: Lane::ProductCode,
            panic: None,
            stdout: stdout.to_string(),
        },
        reference: Outcome {
            exit_status: 0,
            kind: OutcomeKind::Ok,
            lane: Lane::ReferenceCode,
            panic: None,
            stdout: String::new(),
        },
    }
}

#[test]
fn groups_after_a_failure_still_run_at_the_strongest_code() {
    check_groups_after_a_failure_still_run_at_the_strongest_code();
}

fn check_groups_after_a_failure_still_run_at_the_strongest_code() {
    let groups = [
        Err(Failure::finding("initial discrepancy")),
        Err(Failure::tool("missing object")),
        Ok(vec![pair("generated/1.rs", "differing stdout")]),
        Err(Failure::tool("later fault")),
    ];
    let failure = reduce_groups("generate.core", groups).unwrap_err();
    assert_eq!(failure.code, 2);
    assert!(failure.message.starts_with("generate.core: missing object"));
    assert!(failure.message.contains("difference generated/1.rs stdout"));
    let findings = [
        Err(Failure::finding("first case")),
        Err(Failure::finding("second case")),
    ];
    let failure = reduce_groups("generate.core", findings).unwrap_err();
    assert_eq!(failure.code, 1);
    assert!(failure.message.contains("first case"));
    let pairs = reduce_groups(
        "generate.core",
        [
            Ok(vec![pair("generated/2.rs", "")]),
            Ok(vec![pair("generated/1.rs", "")]),
        ],
    )
    .unwrap();
    let ids: Vec<_> = pairs.iter().map(|pair| pair.id.as_str()).collect();
    assert_eq!(ids, ["generated/1.rs", "generated/2.rs"]);
}

#[test]
fn a_promoted_fixture_replaces_its_table_without_truncating_a_hard_link() {
    check_a_promoted_fixture_replaces_its_table_without_truncating_a_hard_link();
}

fn check_a_promoted_fixture_replaces_its_table_without_truncating_a_hard_link() {
    let scratch = Scratch::new();
    let capability = "syntax.fixture";
    fixture(&scratch, "", capability, 1);
    let grants = scratch.path().join("grants.json");
    scratch.write("grants.json", "sentinel grants\n");
    let alias = scratch.path().join("grants.alias.json");
    std::fs::hard_link(&grants, &alias).unwrap();
    let request = Request {
        mode: Mode::Promote,
        ..request(&scratch, "", capability)
    };
    let prepared = prepare(&request).unwrap();
    judge(&request, &prepared, || Ok(Pin::new(Digest::of(b"pin")))).unwrap();
    assert_eq!(std::fs::read(&alias).unwrap(), b"sentinel grants\n");
    let promoted = std::fs::read_to_string(&grants).unwrap();
    assert!(promoted.contains(capability), "{promoted}");
}

fn committed_row(target: &str) -> (receipt::capability::Capability, Binding) {
    let binding = Binding::new(
        Pin::new(Digest::of(b"pin")),
        target.to_owned(),
        Digest::of(b"corpus"),
        Digest::of(b"population"),
        "0.1.0".to_owned(),
        1,
    );
    ("generate.core".parse().unwrap(), binding)
}

#[test]
fn verification_selects_the_bootstrap_row_of_a_multi_target_table() {
    check_verification_selects_the_bootstrap_row_of_a_multi_target_table();
}

fn check_verification_selects_the_bootstrap_row_of_a_multi_target_table() {
    let scratch = Scratch::new();
    let rows = vec![
        committed_row("aarch64-unknown-linux-gnu"),
        committed_row(BOOTSTRAP_TARGET),
    ];
    let table = GrantTable::new(rows).to_vec().unwrap();
    let table = String::from_utf8(table).unwrap();
    assert!(
        table.find("aarch64-unknown-linux-gnu").unwrap() < table.find(BOOTSTRAP_TARGET).unwrap()
    );
    scratch.write("crates/crabinary/grants.json", &table);
    scratch.write("crates/gate/corpus/epochs.json", "{}");
    let binding =
        committed_binding(&request(&scratch, "", "generate.core"), BOOTSTRAP_TARGET).unwrap();
    assert_eq!(binding.target(), BOOTSTRAP_TARGET);
}

#[test]
fn qualifying_and_withheld_permitted_sets_follow_declared_case_capabilities() {
    check_qualifying_and_withheld_permitted_sets_follow_declared_case_capabilities();
}

fn check_qualifying_and_withheld_permitted_sets_follow_declared_case_capabilities() {
    let gen_case = generated::case(0).unwrap();
    let core: receipt::capability::Capability = "generate.core".parse().unwrap();
    let unwind: receipt::capability::Capability = "generate.unwind".parse().unwrap();
    let qualifying = permitted_for_case(&gen_case, &core, false);
    assert!(qualifying.contains(&core));
    assert!(qualifying.contains(&unwind));
    let candidate = Candidate {
        tested: &core,
        permitted: &qualifying,
        corpus: std::path::Path::new("crates/gate/corpus"),
    };
    let line = candidate.line_for(Lane::ProductCode).unwrap();
    let text = String::from_utf8(line).unwrap();
    assert!(text.contains("\"generate.core\""));
    assert!(text.contains("\"generate.unwind\""));
    let withheld = permitted_for_case(&gen_case, &core, true);
    assert!(!withheld.contains(&core));
    assert!(withheld.contains(&unwind));
}
