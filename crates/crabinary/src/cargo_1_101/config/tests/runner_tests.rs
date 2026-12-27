use std::ffi::OsString;

use super::Fixture;
use crate::cargo_1_101::configured_runner_for_target;

fn args(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

fn runner_for_linux(fixture: &Fixture, words: &[&str]) -> (Vec<String>, bool) {
    configured_runner_for_target(
        &args(words),
        "x86_64-unknown-linux-gnu",
        &fixture.project,
        &fixture.home,
    )
    .unwrap()
}

#[test]
fn project_target_runner_disables_capture() {
    check_project_target_runner_disables_capture();
}

fn check_project_target_runner_disables_capture() {
    let fixture = Fixture::new();
    fixture.write_project_config(
        "work/team/app",
        "target.x86_64-unknown-linux-gnu.runner = [\"runner\", \"--flag\"]\n",
    );
    assert_eq!(
        runner_for_linux(&fixture, &["run"]),
        (vec![String::from("runner"), String::from("--flag")], false),
    );
}

#[test]
fn cli_runner_before_but_not_after_a_program_argument_is_cargo_configuration() {
    check_cli_runner_before_but_not_after_a_program_argument_is_cargo_configuration();
}

fn check_cli_runner_before_but_not_after_a_program_argument_is_cargo_configuration() {
    let fixture = Fixture::new();
    let config = "target.x86_64-unknown-linux-gnu.runner=\"runner --fast\"";
    assert_eq!(
        runner_for_linux(&fixture, &["run", "--config", config, "input.txt"]),
        (vec![String::from("runner"), String::from("--fast")], true),
    );
    assert_eq!(
        runner_for_linux(&fixture, &["run", "input.txt", "--config", config]),
        (Vec::new(), false),
    );
}
