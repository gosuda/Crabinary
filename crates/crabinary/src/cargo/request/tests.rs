use std::ffi::OsString;

use super::build_cargo_args;
use crate::cargo_1_101::{ExecutionKind, execution_kind, selected_profile};

fn os_args(items: &[&str]) -> Vec<OsString> {
    items.iter().map(OsString::from).collect()
}

fn check_selected_profile_and_executes_runtime() {
    assert_eq!(selected_profile("build", &os_args(&["-qr"])), "release");
    assert_eq!(selected_profile("build", &os_args(&["-mr"])), "dev");
    assert_eq!(
        selected_profile("build", &os_args(&["--profile", "fast"])),
        "fast"
    );
    assert_eq!(selected_profile("bench", &os_args(&["-r"])), "bench");
    assert_eq!(selected_profile("test", &os_args(&["-qr"])), "release");
    assert_eq!(
        execution_kind("run", &os_args(&["--offline"])),
        ExecutionKind::RunsCode
    );
    assert_eq!(
        execution_kind("test", &os_args(&["--offline"])),
        ExecutionKind::RunsCode
    );
    assert_eq!(
        execution_kind("bench", &os_args(&["--offline"])),
        ExecutionKind::RunsCode
    );
    assert_eq!(
        execution_kind("test", &os_args(&["--no-run", "-qr"])),
        ExecutionKind::BuildOnly
    );
    assert_eq!(
        execution_kind("bench", &os_args(&["--no-run"])),
        ExecutionKind::BuildOnly
    );
    assert_eq!(
        execution_kind("build", &os_args(&["-qr"])),
        ExecutionKind::BuildOnly
    );
    assert_eq!(
        execution_kind("check", &os_args(&["-qr"])),
        ExecutionKind::BuildOnly
    );
    assert_eq!(
        execution_kind("test", &os_args(&["--", "--no-run"])),
        ExecutionKind::RunsCode
    );
}

#[test]
fn selected_profile_and_executes_runtime_follow_cargo_flags() {
    check_selected_profile_and_executes_runtime();
}

#[test]
fn run_program_arguments_do_not_change_cargo_option_classification() {
    check_run_program_arguments_do_not_change_cargo_option_classification();
}

fn check_run_program_arguments_do_not_change_cargo_option_classification() {
    let (args, json_stream, user_json) = build_cargo_args(
        "run",
        &os_args(&["input.txt", "--help", "--message-format=json", "--no-store"]),
        &[],
    );
    assert!(json_stream);
    assert!(!user_json);
    assert_eq!(
        args,
        os_args(&[
            "run",
            "--message-format=json-render-diagnostics",
            "input.txt",
            "--help",
            "--message-format=json",
            "--no-store",
        ])
    );
}

#[test]
fn run_double_dash_before_a_program_argument_still_separates_cargo_options() {
    check_run_double_dash_before_a_program_argument_still_separates_cargo_options();
}

fn check_run_double_dash_before_a_program_argument_still_separates_cargo_options() {
    let (args, _, _) = build_cargo_args(
        "run",
        &os_args(&["--release"]),
        &os_args(&["--", "input.txt"]),
    );
    assert_eq!(
        args,
        os_args(&[
            "run",
            "--message-format=json-render-diagnostics",
            "--release",
            "--",
            "input.txt",
        ])
    );
}
