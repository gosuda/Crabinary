//! Integration regressions for conditional `cfg(...)` runners, config-relative runner and `build.rustdoc` paths, space-containing `crab` install paths, unguessable capture directories, and compiling `--print` flags.
#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(format!(
        "runner-cfg-hardening-{name}-{}",
        std::process::id()
    ));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    dir.canonicalize()
}

fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    Ok((state, store))
}

fn assert_ok_exit(output: &Output) {
    assert_eq!(
        output.status.code(),
        Some(0),
        "stdout:\n{}\nstderr:\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr),
    );
}

fn write_bin_project(root: &Path, name: &str, main_body: &str) -> io::Result<PathBuf> {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n"
        ),
    )?;
    fs::write(pkg.join("src/main.rs"), main_body)?;
    Ok(pkg)
}

fn write_wrapper_script(path: &Path, body: &str) -> io::Result<()> {
    fs::write(path, body)?;
    fs::set_permissions(path, fs::Permissions::from_mode(0o755))
}

fn write_cfg_and_doc_wrappers(ws: &Path, runner_log: &Path, rustdoc_log: &Path) -> io::Result<()> {
    write_wrapper_script(
        &ws.join("tools/run_wrap.sh"),
        &format!(
            "#!/bin/sh\nprintf 'cfg-runner' > '{}'\nexport CFG_WRAP_OK=1\nexec \"$@\"\n",
            runner_log.display()
        ),
    )?;
    let pinned =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustdoc");
    let real_doc = if pinned.is_file() {
        pinned
    } else {
        PathBuf::from("rustdoc")
    };
    write_wrapper_script(
        &ws.join("tools/doc_wrap.sh"),
        &format!(
            "#!/bin/sh\nprintf 'cfg-rustdoc' > '{}'\nexec '{}' \"$@\"\n",
            rustdoc_log.display(),
            real_doc.display()
        ),
    )
}

fn setup_parent_cfg_and_rustdoc_workspace(root: &Path) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let ws = root.join("workspace_parent");
    fs::create_dir_all(ws.join(".cargo"))?;
    fs::create_dir_all(ws.join("tools"))?;
    let runner_log = root.join("cfg_runner.log");
    let rustdoc_log = root.join("cfg_rustdoc.log");
    write_cfg_and_doc_wrappers(&ws, &runner_log, &rustdoc_log)?;
    fs::write(
        ws.join(".cargo/config.toml"),
        "[target.'cfg(unix)']\nrunner = \"tools/run_wrap.sh\"\n\n[build]\nrustdoc = \"./tools/doc_wrap.sh\"\n",
    )?;
    let sub = write_bin_project(
        &ws,
        "sub_app",
        "fn main() { assert_eq!(std::env::var(\"CFG_WRAP_OK\").as_deref(), Ok(\"1\")); }\n",
    )?;
    fs::write(
        sub.join("src/lib.rs"),
        "/// ```\n/// assert_eq!(std::env::var(\"CFG_WRAP_OK\").as_deref(), Ok(\"1\"));\n/// ```\npub fn check() {}\n",
    )?;
    Ok((sub, runner_log, rustdoc_log))
}

fn run_crab_in(cwd: &Path, state: &Path, store: &Path, args: &[&str]) -> io::Result<()> {
    let out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(args)
        .current_dir(cwd)
        .env("XDG_STATE_HOME", state)
        .env("CRABINARY_STORE", store)
        .env_remove("RUSTDOC")
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&out);
    Ok(())
}

fn check_cfg_relative_runner_and_configured_rustdoc() -> io::Result<()> {
    let root = fixture_dir("cfg-rel-rustdoc")?;
    let (sub, runner_log, rustdoc_log) = setup_parent_cfg_and_rustdoc_workspace(&root)?;
    let (state, store) = create_state_and_store(&root)?;
    run_crab_in(&sub, &state, &store, &["run", "--offline"])?;
    assert_eq!(fs::read_to_string(&runner_log)?, "cfg-runner");
    fs::remove_file(&runner_log)?;
    run_crab_in(&sub, &state, &store, &["test", "--doc", "--offline"])?;
    assert_eq!(fs::read_to_string(&rustdoc_log)?, "cfg-rustdoc");
    assert_eq!(fs::read_to_string(&runner_log)?, "cfg-runner");
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn conditional_cfg_relative_runner_and_configured_build_rustdoc_execute_through_capture()
-> io::Result<()> {
    check_cfg_relative_runner_and_configured_rustdoc()
}

fn setup_spaced_crab_and_tmpdir(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let space_bin_dir = root.join("Crab Tools").join("bin directory");
    let space_tmp = root.join("Temp With Spaces");
    fs::create_dir_all(&space_bin_dir)?;
    fs::create_dir_all(&space_tmp)?;
    for seq in 0..8 {
        let _ =
            fs::create_dir_all(space_tmp.join(format!("crab-cap-{}-{seq}", std::process::id())));
    }
    let spaced_crab = space_bin_dir.join("crab");
    fs::copy(env!("CARGO_BIN_EXE_crab"), &spaced_crab)?;
    fs::set_permissions(&spaced_crab, fs::Permissions::from_mode(0o755))?;
    Ok((spaced_crab, space_tmp))
}

fn check_space_in_crab_path_with_string_runner_and_planted_tmpdir() -> io::Result<()> {
    let root = fixture_dir("space-crab-path")?;
    let (spaced_crab, space_tmp) = setup_spaced_crab_and_tmpdir(&root)?;
    let pkg = write_bin_project(
        &root,
        "spaced_crab_pkg",
        "fn main() { println!(\"spaced-crab-ok\"); }\n",
    )?;
    fs::create_dir_all(pkg.join(".cargo"))?;
    fs::write(
        pkg.join(".cargo/config.toml"),
        format!(
            "[target.{}]\nrunner = \"/usr/bin/env\"\n",
            platform::host::HOST_TRIPLE
        ),
    )?;
    let (state, store) = create_state_and_store(&root)?;
    let out = Command::new(&spaced_crab)
        .args(["run", "--offline"])
        .current_dir(&pkg)
        .env("TMPDIR", &space_tmp)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&out);
    assert!(String::from_utf8_lossy(&out.stdout).contains("spaced-crab-ok"));
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn string_runner_with_spaces_in_crab_path_and_planted_tmpdir_succeeds() -> io::Result<()> {
    check_space_in_crab_path_with_string_runner_and_planted_tmpdir()
}

fn count_receipt_json_files(receipts_dir: &Path) -> io::Result<usize> {
    let mut count = 0;
    for entry in fs::read_dir(receipts_dir)? {
        let path = entry?.path();
        if path.extension().is_some_and(|ext| ext == "json") {
            count += 1;
        }
    }
    Ok(count)
}

fn check_rustflags_print_link_args_persists_receipts() -> io::Result<()> {
    let root = fixture_dir("print-link-args")?;
    let pkg = write_bin_project(&root, "print_link_pkg", "fn main() {}\n")?;
    let (state, store) = create_state_and_store(&root)?;
    let out = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "--offline"])
        .current_dir(&pkg)
        .env("RUSTFLAGS", "--print=link-args")
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO")
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()?;
    assert_ok_exit(&out);
    let receipts_dir = pkg.join("target/crabinary/receipts");
    assert!(count_receipt_json_files(&receipts_dir)? >= 2);
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[test]
fn rustflags_compiling_print_link_args_persists_unit_and_command_receipts() -> io::Result<()> {
    check_rustflags_print_link_args_persists_receipts()
}
