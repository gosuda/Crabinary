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
    let cargo = cwd.join("cargo");
    fs::write(
        &cargo,
        "#!/bin/sh\nprintf started > \"$FOREIGN_TARGET_MARKER\"\n",
    )?;
    let mut permissions = fs::metadata(&cargo)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
    }
    fs::set_permissions(&cargo, permissions)?;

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
