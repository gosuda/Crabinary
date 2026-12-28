use std::ffi::OsString;
#[cfg(unix)]
use std::fs;

use super::{build_cargo_args, normalize_absolute};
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

#[test]
fn no_store_and_both_short_message_format_forms_rewrite_through_adapter() {
    check_no_store_and_both_short_message_format_forms();
}

fn check_no_store_and_both_short_message_format_forms() {
    let (sep_args, sep_json, sep_user_json) = build_cargo_args(
        "build",
        &os_args(&["--no-store", "--message-format", "short", "--offline"]),
        &[],
    );
    assert!(sep_json);
    assert!(!sep_user_json);
    assert_eq!(
        sep_args,
        os_args(&[
            "build",
            "--message-format=json-diagnostic-short,json-render-diagnostics",
            "--offline",
        ])
    );

    let (eq_args, eq_json, eq_user_json) = build_cargo_args(
        "build",
        &os_args(&["--message-format=short", "--no-store", "--offline"]),
        &[],
    );
    assert!(eq_json);
    assert!(!eq_user_json);
    assert_eq!(
        eq_args,
        os_args(&[
            "build",
            "--message-format=json-diagnostic-short,json-render-diagnostics",
            "--offline",
        ])
    );
}

#[cfg(unix)]
fn check_symlinked_target_dir_resolves_link_before_parent() {
    let root = crate::cargo::tests::fixture_root();
    let project_src = root.join("project/src");
    fs::create_dir_all(&project_src).unwrap();
    let link = root.join("link");
    std::os::unix::fs::symlink(&project_src, &link).unwrap();
    let resolved = normalize_absolute(&link.join("../out"));
    let expected = root.join("project").canonicalize().unwrap().join("out");
    let _ = fs::remove_dir_all(&root);
    assert_eq!(resolved, expected);
}

#[cfg(unix)]
#[test]
fn symlinked_target_dir_resolves_link_before_parent_components() {
    check_symlinked_target_dir_resolves_link_before_parent();
}
