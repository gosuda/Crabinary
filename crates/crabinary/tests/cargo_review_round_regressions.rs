//! Integration regressions for group-writable configured-runner rejection, private staged executable runs, symlinked `--target-dir` parent resolution, two-step conditional `rustflags`, alphabetical `cfg(...)` table ordering, and CLI `--config` file aliases.

#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::{PermissionsExt as _, symlink};
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let path = std::env::temp_dir().join(format!(
        "crab-review-round-{name}-{}",
        platform::process::current_process_id()
    ));
    let _ = fs::remove_dir_all(&path);
    fs::create_dir_all(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o755))?;
    Ok(path)
}

fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    let authority = state.join("crabinary");
    fs::create_dir_all(&authority)?;
    fs::set_permissions(&authority, fs::Permissions::from_mode(0o700))?;
    fs::create_dir_all(&store)?;
    fs::set_permissions(&store, fs::Permissions::from_mode(0o700))?;
    Ok((state, store))
}

fn write_bin_project(root: &Path, name: &str, main_src: &str) -> io::Result<PathBuf> {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        format!("[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n"),
    )?;
    fs::write(pkg.join("src/main.rs"), main_src)?;
    Ok(pkg)
}

fn write_marker_wrapper(script_path: &Path, marker_path: &Path) -> io::Result<()> {
    fs::write(
        script_path,
        format!(
            "#!/bin/sh\nprintf 'ran' > '{}'\nexec \"$@\"\n",
            marker_path.display()
        ),
    )?;
    fs::set_permissions(script_path, fs::Permissions::from_mode(0o755))
}

fn run_crab(cwd: &Path, state: &Path, store: &Path, args: &[&str]) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .current_dir(cwd)
        .args(args)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .env_remove("RUSTFLAGS")
        .env_remove("CARGO_ENCODED_RUSTFLAGS")
        .output()
}

fn assert_ok_exit(out: &Output) {
    assert!(
        out.status.success(),
        "status={:?}\nstdout={}\nstderr={}",
        out.status.code(),
        String::from_utf8_lossy(&out.stdout),
        String::from_utf8_lossy(&out.stderr),
    );
}

fn make_target_group_writable(pkg: &Path, bin_name: &str) -> io::Result<()> {
    let debug_dir = pkg.join("target/debug");
    fs::set_permissions(&debug_dir, fs::Permissions::from_mode(0o775))?;
    fs::set_permissions(debug_dir.join(bin_name), fs::Permissions::from_mode(0o775))
}

fn check_group_writable_target_rejects_runner_but_stages_direct_run() -> io::Result<()> {
    let root = fixture_dir("group-writable")?;
    let pkg = write_bin_project(
        &root,
        "group_pkg",
        "fn main() { println!(\"direct-staged-ok\"); }\n",
    )?;
    let (state, store) = create_state_and_store(&root)?;
    assert_ok_exit(&run_crab(&pkg, &state, &store, &["build", "--offline"])?);
    make_target_group_writable(&pkg, "group_pkg")?;

    let direct = run_crab(&pkg, &state, &store, &["run", "--offline"])?;
    assert_ok_exit(&direct);
    assert!(String::from_utf8_lossy(&direct.stdout).contains("direct-staged-ok"));

    let marker = root.join("runner_ran.marker");
    let wrap = root.join("wrap.sh");
    write_marker_wrapper(&wrap, &marker)?;
    let cfg = format!(
        "target.{}.runner='{}'",
        platform::host::HOST_TRIPLE,
        wrap.display()
    );
    let blocked = run_crab(
        &pkg,
        &state,
        &store,
        &["run", "--offline", "--config", &cfg],
    )?;
    let _ = fs::remove_dir_all(&root);
    assert_eq!(blocked.status.code(), Some(101));
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn group_writable_target_dir_rejects_configured_runner_while_direct_run_executes_staged_copy()
-> io::Result<()> {
    check_group_writable_target_rejects_runner_but_stages_direct_run()
}

fn setup_two_step_alias_fixture(root: &Path, pkg: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(root.join("real_out_parent/sub"))?;
    symlink(root.join("real_out_parent/sub"), pkg.join("out_link"))?;
    let wrong_marker = root.join("wrong_runner.marker");
    let wrong_wrap = root.join("wrong_wrap.sh");
    write_marker_wrapper(&wrong_wrap, &wrong_marker)?;
    fs::write(
        pkg.join("shared.toml"),
        format!(
            "[target.{}]\nrustflags = [\"--cfg\", \"runner_gate\"]\n[target.'cfg(runner_gate)']\nrustflags = [\"-C\", \"panic=abort\"]\n[target.'cfg(all(runner_gate, panic = \"unwind\"))']\nrunner = \"{}\"\n",
            platform::host::HOST_TRIPLE,
            wrong_wrap.display()
        ),
    )?;
    symlink(pkg.join("shared.toml"), pkg.join("alias.toml"))?;
    Ok(wrong_marker)
}

fn check_symlinked_target_dir_and_config_aliases_and_two_step_flags() -> io::Result<()> {
    let root = fixture_dir("symlink-target-and-flags")?;
    let pkg = write_bin_project(
        &root,
        "flag_pkg",
        "fn main() { println!(\"flag-pkg-ok\"); }\n",
    )?;
    let (state, store) = create_state_and_store(&root)?;
    let wrong_marker = setup_two_step_alias_fixture(&root, &pkg)?;
    let out = run_crab(
        &pkg,
        &state,
        &store,
        &[
            "run",
            "--offline",
            "--target-dir",
            "out_link/../actual_target",
            "--config",
            "shared.toml",
            "--config",
            "alias.toml",
        ],
    )?;
    assert_ok_exit(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("flag-pkg-ok"));
    assert!(!wrong_marker.exists());
    assert!(
        root.join("real_out_parent/actual_target/crabinary/receipts")
            .is_dir()
    );
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn symlinked_target_dir_config_aliases_and_two_step_conditional_rustflags_succeed() -> io::Result<()>
{
    check_symlinked_target_dir_and_config_aliases_and_two_step_flags()
}
