//! Integration tests for the `crab` adapter entry point.
//!
//! Verifies that invoking `crab` in the `compiler` role with `--version`
//! reports the same version as the pinned toolchain `rustc`.

use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

fn toolchain_rustc() -> PathBuf {
    let rustup = std::env::var_os("RUSTUP_HOME")
        .filter(|value| !value.is_empty())
        .map_or_else(
            || {
                let home = std::env::var_os("HOME")
                    .filter(|value| !value.is_empty())
                    .map_or_else(|| PathBuf::from("/"), PathBuf::from);
                home.join(".rustup")
            },
            PathBuf::from,
        );
    rustup.join("toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/rustc")
}

fn store_dir() -> io::Result<PathBuf> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("adapter-entry-store");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    Ok(dir)
}

fn run_role_version() -> io::Result<Vec<u8>> {
    let store = store_dir()?;
    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .arg("--version")
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_STORE", &store)
        .output()?;
    if !output.status.success() {
        return Err(io::Error::other(format!(
            "role failed with {}: {}",
            output.status,
            String::from_utf8_lossy(&output.stderr)
        )));
    }
    Ok(output.stdout)
}

fn check_role_version_matches_pinned_rustc() -> io::Result<()> {
    let expected = Command::new(toolchain_rustc()).arg("--version").output()?;
    if !expected.status.success() {
        return Err(io::Error::other(format!(
            "pinned rustc failed with {}",
            expected.status
        )));
    }
    if run_role_version()? != expected.stdout {
        return Err(io::Error::other("role version differs from pinned rustc"));
    }
    Ok(())
}

#[test]
fn role_version_matches_pinned_rustc() -> io::Result<()> {
    check_role_version_matches_pinned_rustc()
}
