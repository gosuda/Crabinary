use std::ffi::OsString;
#[cfg(unix)]
use std::fs;

use super::{RequestError, build_cargo_args, normalize_absolute};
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
    )
    .unwrap();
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
    )
    .unwrap();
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

fn check_inserts_json_render_for_no_format() {
    let (args, stream, forward) = build_cargo_args("build", &os_args(&["--offline"]), &[]).unwrap();
    assert!(stream);
    assert!(!forward);
    assert_eq!(args[1], "--message-format=json-render-diagnostics");
}

#[test]
fn inserts_json_render_for_no_format() {
    check_inserts_json_render_for_no_format();
}

fn check_rewrites_text_formats() {
    let (short, _, _) =
        build_cargo_args("build", &os_args(&["--message-format=short"]), &[]).unwrap();
    assert_eq!(
        short[1],
        "--message-format=json-diagnostic-short,json-render-diagnostics"
    );
    let (human, _, _) =
        build_cargo_args("build", &os_args(&["--message-format=human"]), &[]).unwrap();
    assert_eq!(human[1], "--message-format=json-render-diagnostics");
}

#[test]
fn rewrites_text_formats() {
    check_rewrites_text_formats();
}

fn check_keeps_json_formats_and_preserves_after_separator() {
    let before = os_args(&["--message-format=json"]);
    let tail = os_args(&["--", "--message-format=human"]);
    let (args, _, forward) = build_cargo_args("run", &before, &tail).unwrap();
    assert!(forward);
    assert_eq!(args[3], "--message-format=human");
    let repeated = os_args(&[
        "--message-format=json,json-diagnostic-short",
        "--message-format",
        "json-diagnostic-rendered-ansi",
    ]);
    let (args, _, forward) = build_cargo_args("build", &repeated, &[]).unwrap();
    assert!(forward);
    assert_eq!(&args[1..], repeated);
}

#[test]
fn keeps_json_formats_and_preserves_after_separator() {
    check_keeps_json_formats_and_preserves_after_separator();
}

fn check_rejects_two_kinds() {
    for input in [
        &["--message-format=human,json"][..],
        &["--message-format=short,json-diagnostic-short"][..],
        &["--message-format=human", "--message-format=short"][..],
        &["--message-format=human", "--message-format=json"][..],
    ] {
        assert!(matches!(
            build_cargo_args("build", &os_args(input), &[]),
            Err(RequestError::Conflict)
        ));
    }
}

#[test]
fn rejects_two_kinds() {
    check_rejects_two_kinds();
}
