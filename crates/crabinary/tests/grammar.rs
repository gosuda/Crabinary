//! The S0 command grammar through the built `crab` executable.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use receipt::digest::Digest;

fn empty_directory(name: &str) -> io::Result<PathBuf> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory)?;
    }
    fs::create_dir_all(&directory)?;
    Ok(directory)
}

fn crab(args: &[&str], cwd: &Path) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(args)
        .current_dir(cwd)
        .output()
}

fn write_executable(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, text)?;
    let mut permissions = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
    }
    fs::set_permissions(path, permissions)
}

fn fake_cargo(cwd: &Path, variable: &str) -> io::Result<PathBuf> {
    let cargo = cwd.join("cargo");
    write_executable(
        &cargo,
        &format!("#!/bin/sh\nprintf started > \"${variable}\"\n"),
    )?;
    Ok(cargo)
}

fn write_target_stdlib(rustup: &Path, target: &str) -> io::Result<()> {
    let library = rustup.join(format!(
        "toolchains/1.100.1-x86_64-unknown-linux-gnu/lib/rustlib/{target}/lib"
    ));
    fs::create_dir_all(&library)?;
    fs::write(library.join("libstd-readiness.rlib"), b"std")
}

fn canonical_by_jq(json: &str) -> io::Result<String> {
    let mut jq = Command::new("jq")
        .args(["-jcS", "."])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    if let Some(mut stdin) = jq.stdin.take() {
        stdin.write_all(json.as_bytes())?;
    }
    String::from_utf8(jq.wait_with_output()?.stdout).map_err(io::Error::other)
}

fn check_help_exits_zero_without_a_receipt() -> io::Result<()> {
    let output = crab(&["--help"], &empty_directory("help")?)?;
    assert_eq!(output.status.code(), Some(0));
    assert!(output.stdout.starts_with(b"Usage: crab <command>\n"));
    assert_eq!(output.stderr, b"");
    Ok(())
}

#[test]
fn help_exits_zero_without_a_receipt() -> io::Result<()> {
    check_help_exits_zero_without_a_receipt()
}

fn check_every_refusal_prints_its_diagnostic_and_one_receipt_and_writes_no_file() -> io::Result<()>
{
    let mut cases: Vec<(Vec<&str>, i32, String)> = Vec::new();
    let later = [
        "fmt", "lint", "doc", "explain", "watch", "audit", "dap", "lsp",
    ];
    for command in later {
        let line = format!("NotDelivered: {command} is not available in this build");
        cases.push((vec![command], 101, line));
    }
    for sub in ["verify", "gc", "du"] {
        let line = format!("NotDelivered: store {sub} is not available in this build");
        cases.push((vec!["store", sub], 101, line));
    }
    for command in ["repl", "eval"] {
        let line = format!("Deferred: {command} is deferred");
        cases.push((vec![command], 101, line));
    }
    cases.push((
        vec!["nosuchcmd"],
        101,
        "UnknownCommand: nosuchcmd".to_owned(),
    ));
    cases.push((vec!["a\nb"], 101, "UnknownCommand: a\\nb".to_owned()));
    cases.push((
        vec!["doctor", "--nosuchflag"],
        1,
        "FlagGrammar: invalid arguments for doctor".to_owned(),
    ));

    let cwd = empty_directory("refusals")?;
    for (args, status, line) in cases {
        let output = crab(&args, &cwd)?;
        assert_eq!(output.status.code(), Some(status), "{args:?}");
        assert_eq!(output.stdout, b"", "{args:?}");
        let stderr = String::from_utf8_lossy(&output.stderr);
        let receipt = stderr
            .strip_prefix(&format!("crab: {line}: run crab --help\n"))
            .and_then(|rest| rest.strip_suffix('\n'))
            .ok_or_else(|| io::Error::other(format!("{args:?}: {stderr}")))?;
        assert!(!receipt.contains('\n'), "{args:?}: {stderr}");
        assert_eq!(canonical_by_jq(receipt)?, receipt, "{args:?}");
    }
    assert_eq!(fs::read_dir(cwd)?.count(), 0);
    Ok(())
}

#[test]
fn every_refusal_prints_its_diagnostic_and_one_receipt_and_writes_no_file() -> io::Result<()> {
    check_every_refusal_prints_its_diagnostic_and_one_receipt_and_writes_no_file()
}

fn check_a_foreign_target_is_refused_before_cargo_starts() -> io::Result<()> {
    let cwd = empty_directory("foreign-target")?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "FOREIGN_TARGET_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["build", "--target", "riscv64gc-unknown-linux-gnu"])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("FOREIGN_TARGET_MARKER", &marker)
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
    assert_eq!(fs::read_dir(&cwd)?.count(), 1);
    Ok(())
}

#[test]
fn a_foreign_target_is_refused_before_cargo_starts() -> io::Result<()> {
    check_a_foreign_target_is_refused_before_cargo_starts()
}

fn check_a_matrix_target_without_standard_library_is_refused_before_cargo_starts() -> io::Result<()>
{
    let cwd = empty_directory("missing-target-std")?;
    let rustup = cwd.join("rustup");
    fs::create_dir_all(rustup.join("toolchains/1.100.1-x86_64-unknown-linux-gnu/lib/rustlib"))?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "TARGET_STD_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["check", "--target", "aarch64-unknown-linux-gnu"])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("RUSTUP_HOME", &rustup)
        .env("TARGET_STD_MARKER", &marker)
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
fn a_matrix_target_without_standard_library_is_refused_before_cargo_starts() -> io::Result<()> {
    check_a_matrix_target_without_standard_library_is_refused_before_cargo_starts()
}

fn check_a_matrix_target_with_standard_library_reaches_cargo() -> io::Result<()> {
    let cwd = empty_directory("present-target-std")?;
    let rustup = cwd.join("rustup");
    let library = rustup.join(
        "toolchains/1.100.1-x86_64-unknown-linux-gnu/lib/rustlib/aarch64-unknown-linux-gnu/lib",
    );
    fs::create_dir_all(&library)?;
    fs::write(library.join("libstd-readiness.rlib"), b"std")?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "TARGET_STD_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["check", "--target", "aarch64-unknown-linux-gnu"])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("RUSTUP_HOME", &rustup)
        .env("TARGET_STD_MARKER", &marker)
        .output()?;

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(fs::read(&marker)?, b"started");
    Ok(())
}

#[test]
fn a_matrix_target_with_standard_library_reaches_cargo() -> io::Result<()> {
    check_a_matrix_target_with_standard_library_reaches_cargo()
}

fn check_a_foreign_environment_target_is_refused_before_cargo_starts() -> io::Result<()> {
    let cwd = empty_directory("foreign-env-target")?;
    let rustup = cwd.join("rustup");
    write_target_stdlib(&rustup, "x86_64-unknown-linux-gnu")?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "FOREIGN_ENV_TARGET_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["check"])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("CARGO_BUILD_TARGET", "riscv64gc-unknown-linux-gnu")
        .env("RUSTUP_HOME", &rustup)
        .env("FOREIGN_ENV_TARGET_MARKER", &marker)
        .output()?;

    assert_eq!(output.status.code(), Some(101));
    assert_eq!(output.stdout, b"");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with(
            "crab: ForeignTarget: riscv64gc-unknown-linux-gnu is outside the compilation-target matrix: use a target triple of the D61 matrix\n"
        ),
        "{stderr}"
    );
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn a_foreign_environment_target_is_refused_before_cargo_starts() -> io::Result<()> {
    check_a_foreign_environment_target_is_refused_before_cargo_starts()
}

fn check_an_environment_target_scopes_the_standard_library_probe() -> io::Result<()> {
    let cwd = empty_directory("environment-target-std")?;
    let rustup = cwd.join("rustup");
    write_target_stdlib(&rustup, "x86_64-unknown-linux-gnu")?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "ENV_TARGET_STD_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["check"])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("CARGO_BUILD_TARGET", "aarch64-unknown-linux-gnu")
        .env("RUSTUP_HOME", &rustup)
        .env("ENV_TARGET_STD_MARKER", &marker)
        .output()?;

    assert_eq!(output.status.code(), Some(101));
    assert_eq!(output.stdout, b"");
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(
        stderr.starts_with(
            "crab: TargetPrerequisiteMissing: aarch64-unknown-linux-gnu is missing target standard library: install rust-std for aarch64-unknown-linux-gnu in the pinned toolchain\n"
        ),
        "{stderr}"
    );
    assert!(!marker.exists());
    Ok(())
}

#[test]
fn an_environment_target_scopes_the_standard_library_probe() -> io::Result<()> {
    check_an_environment_target_scopes_the_standard_library_probe()
}

fn check_an_environment_target_with_standard_library_reaches_cargo() -> io::Result<()> {
    let cwd = empty_directory("present-environment-target-std")?;
    let rustup = cwd.join("rustup");
    write_target_stdlib(&rustup, "x86_64-unknown-linux-gnu")?;
    write_target_stdlib(&rustup, "aarch64-unknown-linux-gnu")?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "PRESENT_ENV_TARGET_STD_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["check"])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("CARGO_BUILD_TARGET", "aarch64-unknown-linux-gnu")
        .env("RUSTUP_HOME", &rustup)
        .env("PRESENT_ENV_TARGET_STD_MARKER", &marker)
        .output()?;

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(fs::read(&marker)?, b"started");
    Ok(())
}

#[test]
fn an_environment_target_with_standard_library_reaches_cargo() -> io::Result<()> {
    check_an_environment_target_with_standard_library_reaches_cargo()
}

fn check_an_explicit_target_overrides_the_environment_target() -> io::Result<()> {
    let cwd = empty_directory("explicit-over-environment-target")?;
    let rustup = cwd.join("rustup");
    write_target_stdlib(&rustup, "x86_64-unknown-linux-gnu")?;
    let marker = cwd.join("cargo-started");
    let cargo = fake_cargo(&cwd, "EXPLICIT_ENV_TARGET_MARKER")?;

    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["check", "--target", "x86_64-unknown-linux-gnu"])
        .current_dir(&cwd)
        .env("CARGO", &cargo)
        .env("CARGO_BUILD_TARGET", "riscv64gc-unknown-linux-gnu")
        .env("RUSTUP_HOME", &rustup)
        .env("EXPLICIT_ENV_TARGET_MARKER", &marker)
        .output()?;

    assert_eq!(output.status.code(), Some(0));
    assert_eq!(fs::read(&marker)?, b"started");
    Ok(())
}

#[test]
fn an_explicit_target_overrides_the_environment_target() -> io::Result<()> {
    check_an_explicit_target_overrides_the_environment_target()
}

fn check_the_receipt_pin_is_the_digest_of_the_pinned_rustc_version() -> io::Result<()> {
    let rustup = match std::env::var_os("RUSTUP_HOME") {
        Some(rustup_home) => PathBuf::from(rustup_home),
        None => PathBuf::from(
            std::env::var_os("HOME").ok_or_else(|| io::Error::other("HOME is unset"))?,
        )
        .join(".rustup"),
    };
    let rustc = rustup.join("toolchains/1.100.1-x86_64-unknown-linux-gnu/bin/rustc");
    let version = Command::new(rustc).arg("-vV").output()?.stdout;

    let output = crab(&["repl"], &empty_directory("pin")?)?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    let pin = format!("\"pin\":\"{}\"", Digest::of(&version).to_hex());
    assert!(stderr.contains(&pin), "{stderr}");
    Ok(())
}

#[test]
fn the_receipt_pin_is_the_digest_of_the_pinned_rustc_version() -> io::Result<()> {
    check_the_receipt_pin_is_the_digest_of_the_pinned_rustc_version()
}
