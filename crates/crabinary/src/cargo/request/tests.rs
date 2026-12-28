use std::ffi::OsString;
use std::fs;

use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{CargoRequest, normalize_absolute, strip_crabinary_no_store};
use crate::cargo_1_101::{
    ExecutionKind, execution_kind, normalize_cargo_invocation, selected_profile, split_command_args,
};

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
    let raw = os_args(&["input.txt", "--help", "--message-format=json", "--no-store"]);
    let (before_dash, scan, dash_tail) = split_command_args("run", &raw);
    let stripped = strip_crabinary_no_store(before_dash, scan.len());
    let norm = normalize_cargo_invocation("run", &stripped, dash_tail);
    assert!(norm.json_stream);
    assert!(!norm.user_wants_json_stdout);
    assert_eq!(
        norm.cargo_args,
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
    let raw = os_args(&["--release", "--", "input.txt"]);
    let (before_dash, scan, dash_tail) = split_command_args("run", &raw);
    let stripped = strip_crabinary_no_store(before_dash, scan.len());
    let norm = normalize_cargo_invocation("run", &stripped, dash_tail);
    assert_eq!(
        norm.cargo_args,
        os_args(&[
            "run",
            "--message-format=json-render-diagnostics",
            "--release",
            "--",
            "input.txt",
        ])
    );
}

fn check_request_resolve_rewrites_both_message_format_argument_forms() {
    let root = crate::cargo::tests::fixture_root();
    fs::create_dir_all(root.join("src")).unwrap();
    fs::write(
        root.join("Cargo.toml"),
        "[package]\nname = \"fmt-req\"\nversion = \"0.1.0\"\nedition = \"2024\"\n",
    )
    .unwrap();
    fs::write(root.join("src/lib.rs"), "").unwrap();
    let manifest = root.join("Cargo.toml");
    let m_str = manifest.to_str().unwrap();
    let pin = Pin::new(Digest::of(b"pin"));
    let targets = vec![String::from("x86_64-unknown-linux-gnu")];

    let separate = CargoRequest::resolve(
        pin,
        &targets,
        &os_args(&[
            "check",
            "--no-store",
            "--manifest-path",
            m_str,
            "--message-format",
            "short",
        ]),
    )
    .unwrap();
    assert!(separate.no_store);
    assert!(separate.json_stream);
    assert!(!separate.user_wants_json_stdout);
    assert_eq!(
        separate.cargo_args,
        os_args(&[
            "check",
            "--message-format=json-diagnostic-short,json-render-diagnostics",
            "--manifest-path",
            m_str,
        ])
    );

    let attached = CargoRequest::resolve(
        pin,
        &targets,
        &os_args(&["check", "--manifest-path", m_str, "--message-format=short"]),
    )
    .unwrap();
    assert!(!attached.no_store);
    assert!(!attached.user_wants_json_stdout);
    assert_eq!(
        attached.cargo_args,
        os_args(&[
            "check",
            "--message-format=json-diagnostic-short,json-render-diagnostics",
            "--manifest-path",
            m_str,
        ])
    );

    let json_sep = CargoRequest::resolve(
        pin,
        &targets,
        &os_args(&[
            "build",
            "--manifest-path",
            m_str,
            "--message-format",
            "json",
        ]),
    )
    .unwrap();
    assert!(json_sep.user_wants_json_stdout);
    assert_eq!(
        json_sep.cargo_args,
        os_args(&["build", "--message-format=json", "--manifest-path", m_str])
    );
    let _ = fs::remove_dir_all(&root);
}

#[test]
fn request_resolve_rewrites_both_message_format_argument_forms() {
    check_request_resolve_rewrites_both_message_format_argument_forms();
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
