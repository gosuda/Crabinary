use std::ffi::OsString;

use super::Fixture;
use crate::cargo_1_101::{ResolvedRunner, configured_runner_for_target, configured_rustdoc};

fn args(words: &[&str]) -> Vec<OsString> {
    words.iter().map(OsString::from).collect()
}

fn runner_for_linux(fixture: &Fixture, words: &[&str]) -> ResolvedRunner {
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
        "work/team",
        "[target.'cfg(target_os = \"linux\")']\nrunner = [\"./tools/runner\", \"--flag\"]\n[build]\nrustdoc = \"./tools/my_rustdoc\"\n",
    );
    let expected_runner = fixture
        .root
        .join("work/team")
        .join("./tools/runner")
        .to_string_lossy()
        .into_owned();
    assert_eq!(
        runner_for_linux(&fixture, &["run"]),
        ResolvedRunner::Selected {
            words: vec![expected_runner, String::from("--flag")],
            exact_string_toml: false,
        },
    );
    let rustdoc = configured_rustdoc(&args(&["test"]), None, &fixture.project, &fixture.home)
        .unwrap()
        .unwrap();
    assert_eq!(
        rustdoc,
        fixture
            .root
            .join("work/team")
            .join("./tools/my_rustdoc")
            .into_os_string(),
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
        ResolvedRunner::Selected {
            words: vec![String::from("runner"), String::from("--fast")],
            exact_string_toml: true,
        },
    );
    assert_eq!(
        runner_for_linux(&fixture, &["run", "input.txt", "--config", config]),
        ResolvedRunner::Selected {
            words: Vec::new(),
            exact_string_toml: false,
        },
    );
    fixture.write_project_config(
        "work/team/app",
        "[target.'cfg(target_os = \"linux\")']\nrunner = \"r1\"\n[target.'cfg(unix)']\nrunner = \"r2\"\n",
    );
    assert_eq!(
        runner_for_linux(&fixture, &["run"]),
        ResolvedRunner::AmbiguousCfg,
    );
}
