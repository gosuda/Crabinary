//! Compilation-target selection through the built `crab` executable.

use std::fs;
use std::io;
use std::process::Command;

mod support;
use support::{canonical_by_jq, empty_directory, fake_cargo, write_target_stdlib};

fn check_repeated_targets_validate_every_target_before_cargo_starts() -> io::Result<()> {
    let cwd = empty_directory("repeated-foreign-target")?;
    let rustup = cwd.join("rustup");
    write_target_stdlib(&rustup, "x86_64-unknown-linux-gnu")?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "REPEATED_FOREIGN_TARGET_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args([
            "check",
            "--target",
            "riscv64gc-unknown-linux-gnu",
            "--target",
            "x86_64-unknown-linux-gnu",
        ])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("RUSTUP_HOME", &rustup)
        .env("REPEATED_FOREIGN_TARGET_MARKER", &marker)
        .output()?;

    assert_eq!(output.status.code(), Some(101));
    assert_eq!(output.stdout, b"");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let receipt = stderr
        .strip_prefix(
            "crab: ForeignTarget: riscv64gc-unknown-linux-gnu is outside the compilation-target matrix: use a target triple of the D61 matrix\n",
        )
        .and_then(|rest| rest.strip_suffix('\n'))
        .ok_or_else(|| io::Error::other(format!("unexpected stderr: {stderr}")))?;
    assert!(!receipt.contains('\n'), "{stderr}");
    assert_eq!(canonical_by_jq(receipt)?, receipt, "{stderr}");
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn repeated_targets_validate_every_target_before_cargo_starts() -> io::Result<()> {
    check_repeated_targets_validate_every_target_before_cargo_starts()
}

fn check_repeated_targets_validate_every_standard_library() -> io::Result<()> {
    let cwd = empty_directory("repeated-target-std")?;
    let rustup = cwd.join("rustup");
    write_target_stdlib(&rustup, "x86_64-unknown-linux-gnu")?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "REPEATED_TARGET_STD_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args([
            "check",
            "--target",
            "aarch64-unknown-linux-gnu",
            "--target",
            "x86_64-unknown-linux-gnu",
        ])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("RUSTUP_HOME", &rustup)
        .env("REPEATED_TARGET_STD_MARKER", &marker)
        .output()?;

    assert_eq!(output.status.code(), Some(101));
    assert_eq!(output.stdout, b"");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let receipt = stderr
        .strip_prefix(
            "crab: TargetPrerequisiteMissing: aarch64-unknown-linux-gnu is missing target standard library: install rust-std for aarch64-unknown-linux-gnu in the pinned toolchain\n",
        )
        .and_then(|rest| rest.strip_suffix('\n'))
        .ok_or_else(|| io::Error::other(format!("unexpected stderr: {stderr}")))?;
    assert!(!receipt.contains('\n'), "{stderr}");
    assert_eq!(canonical_by_jq(receipt)?, receipt, "{stderr}");
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn repeated_targets_validate_every_standard_library() -> io::Result<()> {
    check_repeated_targets_validate_every_standard_library()
}

fn check_repeated_targets_with_standard_libraries_reach_cargo() -> io::Result<()> {
    let cwd = empty_directory("repeated-present-target-std")?;
    let rustup = cwd.join("rustup");
    write_target_stdlib(&rustup, "aarch64-unknown-linux-gnu")?;
    write_target_stdlib(&rustup, "x86_64-unknown-linux-gnu")?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "REPEATED_PRESENT_TARGET_STD_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args([
            "check",
            "--target",
            "aarch64-unknown-linux-gnu",
            "--target",
            "x86_64-unknown-linux-gnu",
        ])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("RUSTUP_HOME", &rustup)
        .env("REPEATED_PRESENT_TARGET_STD_MARKER", &marker)
        .output()?;

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(fs::read(&marker)?, b"started");
    Ok(())
}

#[test]
fn repeated_targets_with_standard_libraries_reach_cargo() -> io::Result<()> {
    check_repeated_targets_with_standard_libraries_reach_cargo()
}
