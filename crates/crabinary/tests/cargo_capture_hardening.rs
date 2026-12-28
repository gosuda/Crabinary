//! Regression tests for capture runner hardening: long TMPDIR, terminal-stdin broken pipes, nested Cargo tool env, clustered -qm manifests, detached PTY stdout, late runners, and configured runners.
#![cfg(unix)]

#[path = "support/capture_hardening.rs"]
mod support;

use std::fs;
use std::io;
use std::time::Duration;

use support::{
    assert_ok_exit, create_state_and_store, fixture_dir, remove_unit_receipts, run_crab,
    run_in_detached_pty, spawn_with_pty_stdin, wait_child, wait_for_lines, write_bin_project,
    write_configured_runner_fixture, write_forever_test_project, write_lib_project,
};

fn check_long_tmpdir_exceeding_socket_limit_succeeds() -> io::Result<()> {
    let root = fixture_dir("long-tmpdir")?;
    let long_tmp = root
        .join("a".repeat(55))
        .join("b".repeat(55))
        .join("c".repeat(45));
    fs::create_dir_all(&long_tmp)?;
    assert!(long_tmp.to_string_lossy().len() > 130);
    let pkg = write_bin_project(
        &root,
        "long_tmp_app",
        "fn main() { println!(\"long-tmp-ok\"); }\n",
    )?;
    let (state, store) = create_state_and_store(&root)?;
    let out = run_crab(
        &pkg,
        &state,
        &store,
        &["run", "--offline"],
        Some(("TMPDIR", &long_tmp)),
    )?;
    assert_ok_exit(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("long-tmp-ok"));
    assert_eq!(fs::read_dir(&long_tmp)?.count(), 0);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn long_tmpdir_exceeding_unix_socket_limit_runs_under_capture() -> io::Result<()> {
    check_long_tmpdir_exceeding_socket_limit_succeeds()
}

fn check_nested_cargo_inside_captured_run_uses_clean_compiler_env() -> io::Result<()> {
    let root = fixture_dir("nested-cargo")?;
    let inner = write_lib_project(&root, "inner_ws")?;
    let main_src = concat!(
        "fn main() {\n",
        "    let dir = std::env::var_os(\"INNER_DIR\").unwrap();\n",
        "    let st = std::process::Command::new(\"cargo\")\n",
        "        .args([\"check\", \"--offline\"])\n",
        "        .current_dir(dir)\n",
        "        .status()\n",
        "        .unwrap();\n",
        "    assert!(st.success());\n",
        "    println!(\"nested-cargo-ok\");\n",
        "}\n",
    );
    let outer = write_bin_project(&root, "outer_runner", main_src)?;
    let (state, store) = create_state_and_store(&root)?;
    let out = run_crab(
        &outer,
        &state,
        &store,
        &["run", "--offline"],
        Some(("INNER_DIR", &inner)),
    )?;
    assert_ok_exit(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("nested-cargo-ok"));
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn nested_cargo_invocation_inside_captured_run_does_not_inherit_broken_rustc() -> io::Result<()> {
    check_nested_cargo_inside_captured_run_uses_clean_compiler_env()
}

fn check_clustered_qm_and_missing_run_option_value() -> io::Result<()> {
    let root = fixture_dir("clustered-qm")?;
    let outer = write_lib_project(&root, "outer_ws")?;
    let other = write_lib_project(&outer, "other")?;
    let (state, store) = create_state_and_store(&root)?;
    let out = run_crab(
        &outer,
        &state,
        &store,
        &["build", "-qm", "other/Cargo.toml", "--offline"],
        None,
    )?;
    assert_ok_exit(&out);
    assert!(other.join("target/crabinary/receipts").is_dir());
    assert!(!outer.join("target/crabinary/receipts").exists());
    let bad = run_crab(&outer, &state, &store, &["run", "--jobs"], None)?;
    assert_ne!(bad.status.code(), Some(0));
    let stderr = String::from_utf8_lossy(&bad.stderr);
    assert!(!stderr.contains("panicked at"), "{stderr}");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn clustered_qm_manifest_flag_from_outer_workspace_places_receipts_in_selected_workspace()
-> io::Result<()> {
    check_clustered_qm_and_missing_run_option_value()
}

fn check_multiple_test_runners_approve_after_release() -> io::Result<()> {
    let root = fixture_dir("late-multi-runner")?;
    let pkg = write_lib_project(&root, "multi_test_pkg")?;
    fs::create_dir_all(pkg.join("tests"))?;
    fs::write(
        pkg.join("tests/first.rs"),
        "#[test]\nfn first() { assert_eq!(multi_test_pkg::answer(), 42); }\n",
    )?;
    fs::write(
        pkg.join("tests/second.rs"),
        "#[test]\nfn second() { assert_eq!(multi_test_pkg::answer(), 42); }\n",
    )?;
    let (state, store) = create_state_and_store(&root)?;
    let out = run_crab(&pkg, &state, &store, &["test", "--offline"], None)?;
    assert_ok_exit(&out);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn late_sequential_test_runners_observe_release_approval() -> io::Result<()> {
    check_multiple_test_runners_approve_after_release()
}

fn check_configured_runner_is_chained_and_gated_by_receipts() -> io::Result<()> {
    let root = fixture_dir("configured-runner-gate")?;
    let (pkg, proof) = write_configured_runner_fixture(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let ok = run_crab(&pkg, &state, &store, &["run", "--offline"], None)?;
    assert_ok_exit(&ok);
    assert!(proof.is_file());
    assert!(pkg.join("app_ran.txt").is_file());
    fs::remove_file(&proof)?;
    fs::remove_file(pkg.join("app_ran.txt"))?;
    remove_unit_receipts(&pkg)?;
    let blocked = run_crab(&pkg, &state, &store, &["run", "--offline"], None)?;
    assert_eq!(blocked.status.code(), Some(101));
    assert!(!proof.exists());
    assert!(!pkg.join("app_ran.txt").exists());
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn configured_runner_is_chained_and_blocked_when_receipt_validation_fails() -> io::Result<()> {
    check_configured_runner_is_chained_and_gated_by_receipts()
}

fn check_detached_pty_stdout_without_controlling_terminal() -> io::Result<()> {
    let root = fixture_dir("detached-pty")?;
    let pkg = write_bin_project(
        &root,
        "detached_tty_app",
        "use std::io::IsTerminal as _;\nfn main() { println!(\"tty:{}\", std::io::stdout().is_terminal()); }\n",
    )?;
    let (state, store) = create_state_and_store(&root)?;
    let out = run_in_detached_pty(&pkg, &state, &store)?;
    assert_ok_exit(&out);
    let stdout = String::from_utf8_lossy(&out.stdout);
    assert!(stdout.contains("tty:true"), "{stdout}");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn pty_stdout_without_controlling_terminal_preserves_is_terminal() -> io::Result<()> {
    check_detached_pty_stdout_without_controlling_terminal()
}

fn check_terminal_stdin_broken_pipe_stops_test_child() -> io::Result<()> {
    let root = fixture_dir("tty-stdin-broken-pipe")?;
    let pkg = write_forever_test_project(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    let effect = root.join("effect.log");
    assert_ok_exit(&run_crab(
        &pkg,
        &state,
        &store,
        &["test", "--offline", "--no-run"],
        None,
    )?);
    let mut child = spawn_with_pty_stdin(&pkg, &state, &store, &effect)?;
    wait_for_lines(&effect, 2)?;
    drop(child.stdout.take());
    let status = wait_child(&mut child, Duration::from_secs(5))?;
    assert_eq!(status.code(), Some(101));
    let stopped = fs::read_to_string(&effect)?.lines().count();
    std::thread::sleep(Duration::from_millis(200));
    assert_eq!(fs::read_to_string(&effect)?.lines().count(), stopped);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn terminal_stdin_broken_stdout_pipe_stops_spawned_test_executable() -> io::Result<()> {
    check_terminal_stdin_broken_pipe_stops_test_child()
}
