//! Regression tests for shared-result cache invalidation across role and stage
//! version updates, and clean per-lane filesystem state in crate replay.

use super::archive::pack_crate_archive;
use super::fixture;
use crate::compare::differences;
use crate::corpus::write_script;
use crate::fixture::Scratch;
use crate::run::OutcomeKind;

const STATEFUL_FILES: [(&str, &str); 5] = [
    (
        "Cargo.toml",
        "[package]\nname = \"mini\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n\n[[test]]\nname = \"raw\"\nharness = false\n",
    ),
    ("src/lib.rs", "pub fn value() -> u32 {\n    7\n}\n"),
    ("fixture.txt", "clean\n"),
    (
        "tests/stateful.rs",
        "#[test]\nfn mutates_working_tree() {\n    let manifest = std::path::Path::new(env!(\"CARGO_MANIFEST_DIR\")).join(\"Cargo.toml\");\n    assert!(manifest.is_file());\n    assert_eq!(std::fs::read_to_string(\"fixture.txt\").unwrap(), \"clean\\n\");\n    std::fs::File::create_new(\"lane-marker\").unwrap();\n    std::fs::write(\"fixture.txt\", \"dirty\\n\").unwrap();\n    std::fs::create_dir(\"readonly-dir\").unwrap();\n    let mut permissions = std::fs::metadata(\"readonly-dir\").unwrap().permissions();\n    permissions.set_readonly(true);\n    std::fs::set_permissions(\"readonly-dir\", permissions).unwrap();\n    assert_eq!(mini::value(), 7);\n}\n",
    ),
    (
        "tests/raw.rs",
        "fn main() {\n    std::fs::File::create_new(\"raw-marker\").unwrap();\n}\n",
    ),
];

fn pack_stateful_archive(scratch: &Scratch) {
    let source = scratch.path().join("source/mini-0.1.0");
    let _ = std::fs::remove_dir_all(&source);
    for (name, content) in STATEFUL_FILES {
        scratch.write(&format!("source/mini-0.1.0/{name}"), content);
    }
    pack_crate_archive(scratch);
}

#[test]
fn shared_results_track_role_and_stage_versions_but_ignore_epoch_updates() {
    check_shared_results_track_role_and_stage_versions_but_ignore_epoch_updates();
}

fn check_shared_results_track_role_and_stage_versions_but_ignore_epoch_updates() {
    let fixture = fixture();
    fixture
        .scratch
        .write("corpus/stage_versions.json", r#"{"generate":"0.1.0"}"#);
    fixture
        .scratch
        .write("corpus/epochs.json", r#"{"generate.unwind":1}"#);
    let case = fixture.generated_case(0);
    let permitted = ["generate.core", "generate.unwind"];
    let first = fixture.observe_shared(&[&case], &permitted);
    assert_eq!(differences(&first), Vec::<String>::new());
    let compiled = fixture.lines("log").len();
    assert_eq!(compiled, 1);

    fixture
        .scratch
        .write("corpus/epochs.json", r#"{"generate.unwind":2}"#);
    let after_epoch = fixture.observe_shared(&[&case], &permitted);
    assert_eq!(fixture.lines("log").len(), compiled);
    assert_eq!(differences(&after_epoch), Vec::<String>::new());

    fixture
        .scratch
        .write("corpus/stage_versions.json", r#"{"generate":"0.1.1"}"#);
    let after_version = fixture.observe_shared(&[&case], &permitted);
    assert_eq!(fixture.lines("log").len(), compiled + 1);
    assert_eq!(differences(&after_version), Vec::<String>::new());

    write_script(
        &fixture.tools.role,
        "#!/bin/sh\ncat >/dev/null\nprintf 'regressed compiler role\\n' >&2\nexit 1\n",
    )
    .unwrap();
    let after_role = fixture.observe_shared(&[&case], &permitted);
    assert_ne!(after_role[0].candidate.kind, OutcomeKind::Ok);
    assert_ne!(differences(&after_role), Vec::<String>::new());
}

#[test]
fn crate_replay_resets_filesystem_state_between_reference_and_product_lanes() {
    check_crate_replay_resets_filesystem_state_between_reference_and_product_lanes();
}

fn check_crate_replay_resets_filesystem_state_between_reference_and_product_lanes() {
    let fixture = fixture();
    pack_stateful_archive(&fixture.scratch);
    let case = fixture.crate_case("crates/stateful.crate");
    let seen = fixture.observe_alone(&[&case], &["generate.core", "generate.unwind"]);
    assert_eq!(differences(&seen), Vec::<String>::new());
    assert_eq!(seen[0].reference.stdout, seen[0].candidate.stdout);
    let observed = &seen[0].candidate.stdout;
    assert!(
        observed.contains(r#""name":"mutates_working_tree","outcome":"passed""#),
        "{observed}"
    );
    assert!(
        observed.contains(r#""name":"raw","outcome":"passed""#),
        "{observed}"
    );
}
