use std::fs;
use std::io;
use std::path::Path;
use std::process::{Command, Output};

use super::support::{canonical_by_jq, empty_directory, fake_cargo, write_target_stdlib};

const FOREIGN_TARGET: TargetCase<'static> = TargetCase {
    name: "foreign-target",
    args: &["build", "--target", FOREIGN],
    environment: None,
    installed: None,
    refusal: Some(FOREIGN_ERROR),
};

#[test]
fn a_foreign_target_is_refused_before_cargo_starts() -> io::Result<()> {
    check_target(FOREIGN_TARGET)
}

const ARM: &str = "aarch64-unknown-linux-gnu";
const X86: &str = "x86_64-unknown-linux-gnu";
const FOREIGN: &str = "riscv64gc-unknown-linux-gnu";
const FOREIGN_ERROR: &str = "crab: ForeignTarget: riscv64gc-unknown-linux-gnu is outside the compilation-target matrix: use a target triple of the D61 matrix\n";
const MISSING_ERROR: &str = "crab: TargetPrerequisiteMissing: aarch64-unknown-linux-gnu is missing target standard library: install rust-std for aarch64-unknown-linux-gnu in the pinned toolchain\n";

#[derive(Clone, Copy)]
struct TargetCase<'a> {
    name: &'a str,
    args: &'a [&'a str],
    environment: Option<&'a str>,
    installed: Option<&'a [&'a str]>,
    refusal: Option<&'a str>,
}

fn target_command(case: &TargetCase<'_>, cwd: &Path, marker: &Path) -> io::Result<Command> {
    let cargo = fake_cargo(cwd, "TARGET_MARKER")?;
    let mut command = Command::new(env!("CARGO_BIN_EXE_crab"));
    command
        .args(case.args)
        .current_dir(cwd)
        .env("CARGO", cargo)
        .env_remove("CRABINARY_ROLE")
        .env_remove("CARGO_BUILD_TARGET")
        .env("TARGET_MARKER", marker);
    if let Some(installed) = case.installed {
        let rustup = cwd.join("rustup");
        fs::create_dir_all(platform::host::pin_in(&rustup).join("lib/rustlib"))?;
        for triple in installed {
            write_target_stdlib(&rustup, triple)?;
        }
        command.env("RUSTUP_HOME", &rustup);
    }
    if let Some(target) = case.environment {
        command.env("CARGO_BUILD_TARGET", target);
    }
    Ok(command)
}

fn check_target(case: TargetCase<'_>) -> io::Result<()> {
    let cwd = empty_directory(case.name)?;
    let marker = cwd.join("cargo-started");
    let output = target_command(&case, &cwd, &marker)?.output()?;
    if case.installed.is_none() {
        assert_eq!(fs::read_dir(&cwd)?.count(), 1);
    }
    if let Some(diagnostic) = case.refusal {
        assert!(!marker.exists());
        return assert_target_refusal(&output, diagnostic);
    }
    assert_eq!(output.status.code(), Some(0));
    assert_eq!(fs::read(&marker)?, b"started");
    Ok(())
}

fn assert_target_refusal(output: &Output, diagnostic: &str) -> io::Result<()> {
    assert_eq!(output.status.code(), Some(101));
    assert_eq!(output.stdout, b"");
    let stderr = String::from_utf8_lossy(&output.stderr);
    let receipt = stderr
        .strip_prefix(diagnostic)
        .and_then(|rest| rest.strip_suffix('\n'))
        .ok_or_else(|| io::Error::other(format!("unexpected stderr: {stderr}")))?;
    assert!(!receipt.contains('\n'), "{stderr}");
    assert_eq!(canonical_by_jq(receipt)?, receipt, "{stderr}");
    Ok(())
}

const NO_TARGET_STD: TargetCase<'static> = TargetCase {
    name: "missing-target-std",
    args: &["check", "--target", ARM],
    environment: None,
    installed: Some(&[]),
    refusal: Some(MISSING_ERROR),
};

#[test]
fn a_matrix_target_without_standard_library_is_refused_before_cargo_starts() -> io::Result<()> {
    check_target(NO_TARGET_STD)
}

const PRESENT_TARGET_STD: TargetCase<'static> = TargetCase {
    name: "present-target-std",
    args: &["check", "--target", ARM],
    environment: None,
    installed: Some(&[ARM]),
    refusal: None,
};

#[test]
fn a_matrix_target_with_standard_library_reaches_cargo() -> io::Result<()> {
    check_target(PRESENT_TARGET_STD)
}

const FOREIGN_ENV: TargetCase<'static> = TargetCase {
    name: "foreign-env-target",
    args: &["check"],
    environment: Some(FOREIGN),
    installed: Some(&[X86]),
    refusal: Some(FOREIGN_ERROR),
};

#[test]
fn a_foreign_environment_target_is_refused_before_cargo_starts() -> io::Result<()> {
    check_target(FOREIGN_ENV)
}

const MISSING_ENV_STD: TargetCase<'static> = TargetCase {
    name: "environment-target-std",
    args: &["check"],
    environment: Some(ARM),
    installed: Some(&[X86]),
    refusal: Some(MISSING_ERROR),
};

#[test]
fn an_environment_target_scopes_the_standard_library_probe() -> io::Result<()> {
    check_target(MISSING_ENV_STD)
}

const PRESENT_ENV_STD: TargetCase<'static> = TargetCase {
    name: "present-environment-target-std",
    args: &["check"],
    environment: Some(ARM),
    installed: Some(&[X86, ARM]),
    refusal: None,
};

#[test]
fn an_environment_target_with_standard_library_reaches_cargo() -> io::Result<()> {
    check_target(PRESENT_ENV_STD)
}

const EXPLICIT_TARGET: TargetCase<'static> = TargetCase {
    name: "explicit-over-environment-target",
    args: &["check", "--target", X86],
    environment: Some(FOREIGN),
    installed: Some(&[X86]),
    refusal: None,
};

#[test]
fn an_explicit_target_overrides_the_environment_target() -> io::Result<()> {
    check_target(EXPLICIT_TARGET)
}
