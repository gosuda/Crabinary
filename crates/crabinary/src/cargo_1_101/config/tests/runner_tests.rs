use std::ffi::OsString;
use std::fs;
use std::path::Path;
#[cfg(unix)]
use std::path::PathBuf;

use super::Fixture;
use crate::cargo_1_101::{
    CaptureRunnerRequest, ResolvedRunner, configured_runner_for_target, configured_rustdoc,
    configured_target_dir, synthesize_capture_runner_args,
};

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

#[test]
fn cli_config_files_resolve_relative_runner_and_rustdoc_against_file_grandparent() {
    check_cli_config_file_relative_runner_and_rustdoc();
}

fn check_cli_config_file_relative_runner_and_rustdoc() {
    let fixture = Fixture::new();
    let shared = fixture.root.join("shared");
    fs::create_dir_all(shared.join(".cargo")).unwrap();
    let cfg_path = shared.join(".cargo/run.toml");
    fs::write(
        &cfg_path,
        "[target.x86_64-unknown-linux-gnu]\nrunner = [\"./tools/wrap\", \"\"]\n[build]\nrustdoc = \"tools/doc_wrap\"\n",
    )
    .unwrap();
    let cfg_str = cfg_path.to_string_lossy().into_owned();
    let expected_runner = shared.join("./tools/wrap").to_string_lossy().into_owned();
    assert_eq!(
        runner_for_linux(&fixture, &["run", "--config", &cfg_str]),
        ResolvedRunner::Selected {
            words: vec![expected_runner, String::new()],
            exact_string_toml: false,
        },
    );
    let rustdoc = configured_rustdoc(
        &args(&["test", "--config", &cfg_str]),
        None,
        &fixture.project,
        &fixture.home,
    )
    .unwrap()
    .unwrap();
    assert_eq!(rustdoc, shared.join("tools/doc_wrap").into_os_string());
}

#[cfg(unix)]
fn write_symlinked_cfg_fixture(fixture: &Fixture) -> PathBuf {
    let ext = fixture.root.join("external_cfg");
    fs::create_dir_all(ext.join("nested")).unwrap();
    fs::create_dir_all(ext.join(".cargo")).unwrap();
    std::os::unix::fs::symlink(ext.join("nested"), fixture.project.join("cfg_link")).unwrap();
    let cfg_file = ext.join(".cargo/custom.toml");
    fs::write(
        &cfg_file,
        "[build]\ntarget = \"x86_64-unknown-linux-gnu\"\ntarget-dir = \"custom_out\"\nrustflags = [\"--cfg\", \"crab_cfg_runner_gate\"]\n[target.'cfg(crab_cfg_runner_gate)']\nrunner = \"./tools/gated_runner\"\n",
    )
    .unwrap();
    std::os::unix::fs::symlink(&cfg_file, fixture.project.join("alias.toml")).unwrap();
    cfg_file
}

#[cfg(unix)]
#[test]
fn symlinked_parent_cli_config_path_and_effective_rustflags_resolve_runners() {
    check_symlinked_parent_cli_config_and_rustflags();
}

#[cfg(unix)]
fn check_symlinked_parent_cli_config_and_rustflags() {
    let fixture = Fixture::new();
    let cfg_file = write_symlinked_cfg_fixture(&fixture);
    let rel = "cfg_link/../.cargo/custom.toml";
    let canonical = cfg_file.to_string_lossy().into_owned();
    assert_eq!(
        fixture
            .targets(
                &[
                    "run",
                    "--config",
                    rel,
                    "--config",
                    "alias.toml",
                    "--config",
                    &canonical,
                ],
                None
            )
            .unwrap(),
        vec![String::from("x86_64-unknown-linux-gnu")],
    );
    assert!(
        fixture
            .targets(&["run", "--config", rel, "--config", rel], None)
            .is_err()
    );
    let base = fixture.project.join("cfg_link/..");
    let expected = base.join("./tools/gated_runner").to_string_lossy().into();
    assert_eq!(
        runner_for_linux(&fixture, &["run", "--config", rel]),
        ResolvedRunner::Selected {
            words: vec![expected],
            exact_string_toml: false,
        },
    );
    assert_eq!(
        configured_target_dir(&args(&["run", "--config", rel]), &fixture.project),
        Some(base.join("custom_out")),
    );
}

#[test]
fn two_step_conditional_rustflags_and_alphabetical_cfg_order_match_cargo() {
    check_two_step_conditional_rustflags_and_alphabetical_cfg_order();
}

fn check_two_step_conditional_rustflags_and_alphabetical_cfg_order() {
    let two_step = Fixture::new();
    two_step.write_project_config(
        "work/team/app",
        "[target.x86_64-unknown-linux-gnu]\nrustflags = [\"--cfg\", \"runner_gate\"]\n[target.'cfg(runner_gate)']\nrustflags = [\"-C\", \"panic=abort\"]\n[target.'cfg(all(runner_gate, panic = \"unwind\"))']\nrunner = \"wrong-unwind-runner\"\n",
    );
    assert_eq!(
        runner_for_linux(&two_step, &["run"]),
        ResolvedRunner::Selected {
            words: Vec::new(),
            exact_string_toml: false,
        },
    );
    let ordering = Fixture::new();
    ordering.write_project_config(
        "work/team/app",
        "[target.'cfg(unix)']\nrustflags = [\"-C\", \"panic=unwind\"]\n[target.'cfg(all(unix))']\nrustflags = [\"-C\", \"panic=abort\"]\n[target.'cfg(panic = \"abort\")']\nrunner = \"wrong-abort-runner\"\n",
    );
    assert_eq!(
        runner_for_linux(&ordering, &["run"]),
        ResolvedRunner::Selected {
            words: Vec::new(),
            exact_string_toml: false,
        },
    );
}

#[test]
fn adapter_synthesizes_array_and_string_runner_overrides_before_program_tail() {
    check_adapter_synthesizes_array_and_string_runner_overrides();
}

fn check_adapter_synthesizes_array_and_string_runner_overrides() {
    let fixture = Fixture::new();
    let targets = [String::from("x86_64-unknown-linux-gnu")];
    let cargo_args = args(&["run", "--offline", "prog_arg"]);
    let array_out = synthesize_capture_runner_args(&CaptureRunnerRequest {
        cargo_args: &cargo_args,
        targets: &targets,
        crab_executable: Path::new("/opt/Crab Tools/crab"),
        capture_invocation: "__crabinary_capture_runner",
        env_dir_sentinel: "__crabinary_env_dir",
        terminal_stdout: false,
        launcher_stage_dir: &fixture.root,
        cwd: Some(&fixture.project),
        cargo_home: Some(&fixture.home),
    })
    .unwrap();
    assert!(!array_out.has_user_runner);
    assert_eq!(
        array_out.cargo_args.last(),
        Some(&OsString::from("prog_arg"))
    );
    assert!(
        array_out.cargo_args[2]
            .to_string_lossy()
            .contains("--config")
    );
    assert!(
        array_out.cargo_args[3]
            .to_string_lossy()
            .starts_with("target.x86_64-unknown-linux-gnu.runner=[")
    );
}
