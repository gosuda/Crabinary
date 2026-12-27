//! Coordinator regressions for manifest selection, informational Cargo commands, and terminal runtime stdout.
#![cfg(unix)]

#[path = "support/cargo_terminal.rs"]
mod terminal_support;

use terminal_support::{
    assert_ok_exit, create_state_and_store, expected_command_receipt, fixture_dir, run_in_terminal,
    shell_quote, write_doctest_project, write_interactive_run_project, write_lib_project,
    write_marker_project,
};

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn check_short_manifest_flag_uses_the_selected_workspace() -> io::Result<()> {
    let root = fixture_dir("short-manifest")?;
    let nested = write_lib_project(&root, "nested_pkg")?;
    let (state, store) = create_state_and_store(&root)?;
    let out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "-m", "nested_pkg/Cargo.toml", "--offline"])
        .current_dir(&root)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&out);
    let equals = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "-m=nested_pkg/Cargo.toml", "--offline"])
        .current_dir(&root)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&equals);
    assert!(nested.join("target/crabinary/receipts").is_dir());
    assert!(!root.join("target/crabinary/receipts").exists());
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn short_manifest_flag_uses_the_selected_workspace() -> io::Result<()> {
    check_short_manifest_flag_uses_the_selected_workspace()
}

fn check_cargo_help_does_not_require_storage() -> io::Result<()> {
    let root = fixture_dir("help-no-store")?;
    let fake_cargo = root.join("fake-cargo");
    fs::write(
        &fake_cargo,
        concat!("#!/bin/sh\n", "printf 'cargo help text\\n'\n",),
    )?;
    fs::set_permissions(&fake_cargo, fs::Permissions::from_mode(0o755))?;
    let out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "--help"])
        .current_dir(&root)
        .env("CARGO", &fake_cargo)
        .env_remove("CRABINARY_STORE")
        .env_remove("XDG_CACHE_HOME")
        .env_remove("HOME")
        .output()?;
    assert_eq!(out.status.code(), Some(0));
    assert_eq!(out.stdout, b"cargo help text\n");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn cargo_help_does_not_require_storage() -> io::Result<()> {
    check_cargo_help_does_not_require_storage()
}

fn write_terminal_probe_project(root: &Path) -> io::Result<PathBuf> {
    let pkg = root.join("terminal_probe");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        concat!(
            "[package]\n",
            "name = \"terminal_probe\"\n",
            "version = \"0.1.0\"\n",
            "edition = \"2024\"\n\n",
            "[workspace]\n",
        ),
    )?;
    fs::write(
        pkg.join("src/main.rs"),
        concat!(
            "use std::io::IsTerminal as _;\n",
            "fn main() {\n",
            "    println!(\"tty:{}\", std::io::stdout().is_terminal());\n",
            "}\n",
        ),
    )?;
    Ok(pkg)
}

fn check_terminal_run_preserves_terminal_stdout() -> io::Result<()> {
    let root = fixture_dir("terminal-run")?;
    let pkg = write_terminal_probe_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let crab = shell_quote(env!("CARGO_BIN_EXE_crab"));
    let command_line = format!("{crab} run --offline");
    let out = Command::new("script")
        .args(["-q", "-e", "-c", &command_line, "/dev/null"])
        .current_dir(&pkg)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("tty:true"), "{stdout}");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn terminal_run_preserves_terminal_stdout() -> io::Result<()> {
    check_terminal_run_preserves_terminal_stdout()
}

fn check_terminal_run_preserves_program_args_and_job_control() -> io::Result<()> {
    let root = fixture_dir("terminal-run-args-job")?;
    let pkg = write_interactive_run_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    assert_interactive_run(&pkg, &state, &store, &["run", "--offline"], "args:")?;
    assert_interactive_run(
        &pkg,
        &state,
        &store,
        &["run", "--offline", "input.txt"],
        "args:input.txt",
    )?;
    assert_interactive_run(
        &pkg,
        &state,
        &store,
        &[
            "run",
            "--offline",
            "input.txt",
            "--target=not-a-target",
            "--help",
        ],
        "args:input.txt,--target=not-a-target,--help",
    )?;
    assert!(
        expected_command_receipt(
            &pkg,
            &["--offline", "input.txt", "--target=not-a-target", "--help"]
        )?
        .exists()
    );
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

fn assert_interactive_run(
    pkg: &Path,
    state: &Path,
    store: &Path,
    args: &[&str],
    expected_args: &str,
) -> io::Result<()> {
    let out = run_in_terminal(pkg, state, store, args)?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains(expected_args), "{stdout}");
    assert!(stdout.contains("jobcontrol:true"), "{stdout}");
    Ok(())
}

#[test]
fn terminal_run_preserves_program_args_and_job_control() -> io::Result<()> {
    check_terminal_run_preserves_program_args_and_job_control()
}

fn check_redirected_terminal_run_preserves_job_control() -> io::Result<()> {
    let root = fixture_dir("terminal-run-redirected")?;
    let pkg = write_interactive_run_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let crab = shell_quote(env!("CARGO_BIN_EXE_crab"));
    let command_line = format!("{crab} run --offline > redirected.out");
    let out = Command::new("script")
        .args(["-q", "-e", "-c", &command_line, "/dev/null"])
        .current_dir(&pkg)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let redirected = fs::read_to_string(pkg.join("redirected.out"))?;
    assert!(redirected.contains("jobcontrol:true"), "{redirected}");
    assert!(redirected.contains("tty:false"), "{redirected}");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn redirected_terminal_run_preserves_job_control() -> io::Result<()> {
    check_redirected_terminal_run_preserves_job_control()
}

fn remove_unit_receipts(pkg: &Path) -> io::Result<()> {
    for entry in fs::read_dir(pkg.join("target/crabinary/receipts"))? {
        let path = entry?.path();
        if path
            .extension()
            .is_some_and(|extension| extension == "json")
        {
            fs::remove_file(path)?;
        }
    }
    Ok(())
}

fn check_terminal_run_validates_before_execution() -> io::Result<()> {
    let root = fixture_dir("terminal-run-validation")?;
    let pkg = write_marker_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let build = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "--offline"])
        .current_dir(&pkg)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&build);
    remove_unit_receipts(&pkg)?;
    let out = run_in_terminal(&pkg, &state, &store, &["run", "--offline"])?;
    assert_eq!(
        out.status.code(),
        Some(101),
        "{}",
        String::from_utf8_lossy(&out.stdout)
    );
    assert!(!pkg.join("marker.txt").exists());
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn terminal_run_validates_before_execution() -> io::Result<()> {
    check_terminal_run_validates_before_execution()
}

fn run_direct(pkg: &Path, state: &Path, store: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(args)
        .current_dir(pkg)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
}

fn prepare_missing_receipt_run(pkg: &Path, state: &Path, store: &Path) -> io::Result<()> {
    assert_ok_exit(&run_direct(pkg, state, store, &["build", "--offline"])?);
    remove_unit_receipts(pkg)
}

fn check_piped_run_validates_before_execution() -> io::Result<()> {
    let root = fixture_dir("piped-run-validation")?;
    let pkg = write_marker_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    prepare_missing_receipt_run(&pkg, &state, &store)?;
    let out = run_direct(&pkg, &state, &store, &["run", "--offline"])?;
    assert_eq!(
        out.status.code(),
        Some(101),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!pkg.join("marker.txt").exists());
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn piped_run_validates_before_execution() -> io::Result<()> {
    check_piped_run_validates_before_execution()
}

fn check_doctest_validates_before_execution() -> io::Result<()> {
    let root = fixture_dir("doctest-validation")?;
    let pkg = write_doctest_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    prepare_missing_receipt_run(&pkg, &state, &store)?;
    let out = run_direct(&pkg, &state, &store, &["test", "--doc", "--offline"])?;
    assert_eq!(
        out.status.code(),
        Some(101),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    assert!(!pkg.join("doc-marker.txt").exists());
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn doctest_validates_before_execution() -> io::Result<()> {
    check_doctest_validates_before_execution()
}

fn check_test_doc_runs_doctests() -> io::Result<()> {
    let root = fixture_dir("test-doc")?;
    let pkg = write_doctest_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let out = run_in_terminal(&pkg, &state, &store, &["test", "--doc", "--offline"])?;
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("1 passed"), "{stdout}");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn test_doc_runs_doctests() -> io::Result<()> {
    check_test_doc_runs_doctests()
}
