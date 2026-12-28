use crate::docs::quickstart::{QuickRun, check_runs, extract_commands};
use crate::docs::{DOCTOR_MARKER, compare};
use crate::fixture::Scratch;

const OUT: &str =
    "running 1 test\ntest tests::adds ... ok\ntest result: ok. 1 passed; finished in 0.01s\n";

fn run(name: &str, code: i32, text: &str) -> QuickRun {
    QuickRun {
        name: name.to_string(),
        code: Some(code),
        text: text.to_string(),
    }
}

fn pinned() -> QuickRun {
    run("cargo test", 0, OUT)
}

fn check_extracts_quickstart_commands() {
    let text = "<!-- quickstart -->\n```\ncrab doctor\n\ncrab test\n```\n";
    assert_eq!(
        extract_commands(text).unwrap(),
        ["crab doctor", "crab test"]
    );
}

#[test]
fn extracts_quickstart_commands() {
    check_extracts_quickstart_commands();
}

fn check_matching_runs_pass() {
    let later = OUT.replace("0.01s", "0.02s");
    let runs = [run("crab doctor", 0, ""), run("crab test", 0, &later)];
    assert!(check_runs(&runs, &pinned()).is_ok());
}

#[test]
fn matching_runs_pass() {
    check_matching_runs_pass();
}

fn check_stale_last_command_fails() {
    let runs = [run("crab build", 0, "Compiling quickstart\n")];
    assert_eq!(check_runs(&runs, &pinned()).unwrap_err().code, 1);
}

#[test]
fn stale_last_command_fails() {
    check_stale_last_command_fails();
}

fn check_stale_status_fails() {
    let runs = [run("crab test", 101, "running 1 test\n")];
    assert_eq!(check_runs(&runs, &pinned()).unwrap_err().code, 1);
}

#[test]
fn stale_status_fails() {
    check_stale_status_fails();
}

fn check_failed_earlier_command_fails() {
    let runs = [run("crab doctor", 101, ""), run("crab test", 0, OUT)];
    assert_eq!(check_runs(&runs, &pinned()).unwrap_err().code, 1);
}

#[test]
fn failed_earlier_command_fails() {
    check_failed_earlier_command_fails();
}

fn check_equal_failure_statuses_with_passing_evidence_fails() {
    let later_failed = format!(
        "{OUT}running 1 test\ntest tests::adds ... FAILED\ntest result: FAILED. 0 passed; 1 failed; finished in 0.01s\n"
    );
    for code in [Some(101), None] {
        for text in [OUT, later_failed.as_str()] {
            let mut runs = [run("crab test", 0, text)];
            let mut pinned_run = run("cargo test", 0, text);
            runs[0].code = code;
            pinned_run.code = code;
            assert_eq!(check_runs(&runs, &pinned_run).unwrap_err().code, 1);
        }
    }
}

#[test]
fn equal_failure_statuses_with_passing_evidence_fails() {
    check_equal_failure_statuses_with_passing_evidence_fails();
}

fn check_equal_success_without_passing_outcomes_fails() {
    let texts = [
        "running 0 tests\ntest result: ok. 0 passed; finished in 0.01s\n",
        "running 1 test\ntest tests::adds ... ignored\ntest result: ok. 0 passed; 0 failed; 1 ignored; finished in 0.01s\n",
        "   Compiling quickstart v0.1.0\n    Finished `test` profile [unoptimized + debuginfo] target(s) in 0.01s\n",
        "ok\n",
        "",
    ];
    for text in texts {
        let runs = [run("crab test", 0, text)];
        let pinned_run = run("cargo test", 0, text);
        assert_eq!(check_runs(&runs, &pinned_run).unwrap_err().code, 1);
    }
}

#[test]
fn equal_success_without_passing_outcomes_fails() {
    check_equal_success_without_passing_outcomes_fails();
}

fn check_pass_plus_empty_doctest_group_with_timing_variation_passes() {
    let doc = "running 0 tests\ntest result: ok. 0 passed; finished in 0.01s\n";
    let pinned_text = format!("{OUT}{doc}");
    let candidate_text = pinned_text.replace("0.01s", "0.02s");
    let runs = [run("crab test", 0, &candidate_text)];
    let pinned_run = run("cargo test", 0, &pinned_text);
    assert!(check_runs(&runs, &pinned_run).is_ok());
}

#[test]
fn pass_plus_empty_doctest_group_with_timing_variation_passes() {
    check_pass_plus_empty_doctest_group_with_timing_variation_passes();
}

#[test]
fn a_new_grant_line_stales_the_doctor_block_until_it_is_regenerated() {
    check_a_new_grant_line_stales_the_doctor_block_until_it_is_regenerated();
}

fn check_a_new_grant_line_stales_the_doctor_block_until_it_is_regenerated() {
    let scratch = Scratch::new();
    let path = scratch.path().join("README.md");
    let stdout = "grant generate.core: granted\nversion: ok\n";
    scratch.write(
        "README.md",
        "<!-- crab doctor -->\n```text\nversion: ok\n```\n",
    );
    let failure = compare(&path, DOCTOR_MARKER, stdout).unwrap_err();
    assert_eq!(failure.code, 1);
    assert!(
        failure.message.contains(DOCTOR_MARKER),
        "{}",
        failure.message
    );
    let block = format!("<!-- crab doctor -->\n```text\n{stdout}```\n");
    scratch.write("README.md", &block);
    compare(&path, DOCTOR_MARKER, stdout).unwrap();
}
