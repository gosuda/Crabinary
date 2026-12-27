//! Coordinator regressions for manifest selection, informational Cargo commands, and terminal runtime stdout.
#![cfg(unix)]

use std::fs;
use std::io;
use std::os::unix::fs::PermissionsExt as _;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

fn fixture_dir(name: &str) -> io::Result<PathBuf> {
    let dir = PathBuf::from(env!("CARGO_TARGET_TMPDIR"))
        .join(format!("cargo-terminal-{name}-{}", std::process::id()));
    let _ = fs::remove_dir_all(&dir);
    fs::create_dir_all(&dir)?;
    dir.canonicalize()
}

fn write_lib_project(root: &Path, name: &str) -> io::Result<PathBuf> {
    let pkg = root.join(name);
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        format!(
            "[package]\nname = \"{name}\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n"
        ),
    )?;
    fs::write(
        pkg.join("src/lib.rs"),
        "#[must_use]\npub fn answer() -> i32 { 42 }\n",
    )?;
    Ok(pkg)
}

fn create_state_and_store(root: &Path) -> io::Result<(PathBuf, PathBuf)> {
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    Ok((state, store))
}

fn assert_ok_exit(out: &Output) {
    assert_eq!(
        out.status.code(),
        Some(0),
        "{}",
        String::from_utf8_lossy(&out.stderr)
    );
}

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

fn shell_quote(text: &str) -> String {
    format!("'{}'", text.replace('\'', "'\\''"))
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
