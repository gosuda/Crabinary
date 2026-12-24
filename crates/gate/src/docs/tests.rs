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
