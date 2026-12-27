use std::ffi::OsString;

use super::Fixture;
use crate::cargo::config::configured_runner_present;

fn args(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

fn runner_present(fixture: &Fixture, words: &[&str]) -> bool {
    configured_runner_present(&args(words), &fixture.project, &fixture.home).unwrap()
}

#[test]
fn project_target_runner_disables_capture() {
    check_project_target_runner_disables_capture();
}

fn check_project_target_runner_disables_capture() {
    let fixture = Fixture::new();
    fixture.write_project_config(
        "work/team/app",
        "target.x86_64-unknown-linux-gnu.runner = \"runner\"\n",
    );
    assert!(runner_present(&fixture, &["run"]));
}

#[test]
fn cli_runner_before_but_not_after_a_program_argument_is_cargo_configuration() {
    check_cli_runner_before_but_not_after_a_program_argument_is_cargo_configuration();
}

fn check_cli_runner_before_but_not_after_a_program_argument_is_cargo_configuration() {
    let fixture = Fixture::new();
    let config = "target.x86_64-unknown-linux-gnu.runner=\"runner\"";
    assert!(runner_present(
        &fixture,
        &["run", "--config", config, "input.txt"],
    ));
    assert!(!runner_present(
        &fixture,
        &["run", "input.txt", "--config", config],
    ));
}
