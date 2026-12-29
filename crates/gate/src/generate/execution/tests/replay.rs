use super::{
    Candidate, Fixture, OutcomeKind, capability, crate_archive, differences, fixture, pairs,
};
use crate::corpus::write_script;

const SCRIPT: &str = r#"
fn main() {
    assert!(std::env::var_os("CRABINARY_CANDIDATE_FD").is_none());
    assert_eq!(std::env::args_os().count(), 1);
    if cfg!(fail_script) {
        std::process::exit(77);
    }
    let output = std::env::var("OUT_DIR").unwrap();
    let file = format!("{output}/value.rs");
    assert!(!std::path::Path::new(&file).exists());
    std::fs::write(&file, if cfg!(bad_value) { "0" } else { "42" }).unwrap();
    println!("cargo::rustc-env=GENERATED={file}");
    println!("cargo:rustc-cfg={}", if cfg!(bad_directive) { "wrong" } else { "selected" });
}
"#;

const READER: &str = r#"
#[test]
fn generated_input() {
    assert!(cfg!(selected));
    assert_eq!(include!(concat!(env!("OUT_DIR"), "/value.rs")), 42);
    assert_eq!(std::env::var("GENERATED").unwrap(), env!("GENERATED"));
    assert_eq!(env!("GENERATED"), concat!(env!("OUT_DIR"), "/value.rs"));
    assert_eq!(std::fs::read_to_string(env!("GENERATED")).unwrap(), "42");
}
"#;

fn scripted(cfg: &str) -> Fixture {
    let fixture = fixture();
    let scratch = &fixture.scratch;
    scratch.write("source/mini-0.1.0/build.rs", SCRIPT);
    scratch.write("source/mini-0.1.0/tests/script.rs", READER);
    crate_archive(scratch);
    let role = &fixture.tools.role;
    let script = std::fs::read_to_string(role).unwrap();
    let flags = format!("-C save-temps --cfg {cfg}");
    write_script(role, &script.replace("-C save-temps", &flags)).unwrap();
    fixture
}

#[test]
fn a_build_script_failure_stops_before_the_first_dependent() {
    check_script_failure();
}

fn check_script_failure() {
    let fixture = scripted("fail_script");
    let case = fixture.crate_case("crates/script.crate");
    let seen = fixture.observe_alone(&[&case], &["generate.unwind"]);
    assert_eq!(seen[0].candidate.exit_status, 77);
    assert_eq!(seen[0].candidate.kind, OutcomeKind::Crash);
    assert_eq!(fixture.lines("log").len(), 1);
}

#[test]
fn a_changed_directive_cannot_qualify_with_recorded_flags() {
    check_changed_directive();
}

fn check_changed_directive() {
    let fixture = scripted("bad_directive");
    let case = fixture.crate_case("crates/script.crate");
    let seen = fixture.observe_alone(&[&case], &["generate.unwind"]);
    assert_ne!(differences(&seen), Vec::<String>::new());
    assert_eq!(fixture.lines("log").len(), 1);
}

#[test]
fn generated_inputs_reach_the_candidate_and_preserve_failed_test_status() {
    check_generated_input();
}

fn check_generated_input() {
    let fixture = scripted("bad_value");
    let case = fixture.crate_case("crates/script.crate");
    let seen = fixture.observe_alone(&[&case], &["generate.unwind"]);
    let failed = &seen[0].candidate;
    assert_eq!(failed.exit_status, 101);
    assert_eq!(failed.kind, OutcomeKind::Crash);
    assert!(
        failed
            .stdout
            .contains(r#""name":"generated_input","outcome":"failed""#)
    );
    assert_ne!(differences(&seen), Vec::<String>::new());
}

#[test]
fn matching_script_directives_use_fresh_files_at_compile_and_test_time() {
    check_matching_script();
}

fn check_matching_script() {
    let fixture = scripted("unchanged");
    let case = fixture.crate_case("crates/script.crate");
    let seen = fixture.observe_alone(&[&case], &["generate.unwind"]);
    assert_eq!(differences(&seen), Vec::<String>::new());
    assert!(
        seen[0]
            .candidate
            .stdout
            .contains(r#""name":"generated_input","outcome":"passed""#)
    );
}

#[test]
fn failing_reference_tests_never_start_a_candidate() {
    check_failed_reference();
}

fn check_failed_reference() {
    let fixture = fixture();
    fixture.scratch.write(
        "source/mini-0.1.0/tests/failure.rs",
        "#[test] fn fails() { assert_eq!(1, 2); }",
    );
    crate_archive(&fixture.scratch);
    let tested = capability("generate.unwind");
    let candidate = Candidate {
        tested: &tested,
        permitted: std::slice::from_ref(&tested),
        corpus: &fixture.scratch.path().join("corpus"),
    };
    let case = fixture.crate_case("crates/failure.crate");
    let failure = pairs(&fixture.tools, &[&case], &candidate, None).unwrap_err();
    assert!(failure.message.contains("reference") && failure.message.contains("101"));
    assert!(!fixture.scratch.path().join("log").exists());
}
