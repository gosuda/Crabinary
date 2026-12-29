//! The S0 command grammar through the built `crab` executable.

use std::fs;
use std::io;
use std::ops::Deref;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use receipt::canonical;
use receipt::digest::Digest;
use receipt::receipt::{Receipt, ReceiptId};
use receipt::snapshot::Saved;

mod scratch;
mod support;
#[path = "grammar/targets.rs"]
mod targets;
use support::{canonical_by_jq, empty_directory};

fn crab(args: &[&str], cwd: &Path) -> io::Result<Output> {
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(args)
        .current_dir(cwd)
        .env_remove("CRABINARY_ROLE")
        .env_remove("CARGO")
        .env_remove("CARGO_BUILD_TARGET")
        .env("CARGO_BUILD_BUILD_DIR", cwd.join("build"))
        .env("CRABINARY_STORE", cwd.join("store"))
        .env("XDG_STATE_HOME", cwd.join("state"))
        .output()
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

fn pinned_rustc(cwd: &Path, query: &str) -> io::Result<Output> {
    let pin = platform::host::pin_directory();
    let exe = platform::artifact::toolchain_executable(&pin, "rustc");
    Command::new(exe).arg(query).current_dir(cwd).output()
}

fn check_every_version_query_is_answered_by_the_pinned_compiler() -> io::Result<()> {
    let cwd = scratch::directory("version")?;
    for query in ["-vV", "-Vv", "--version", "-V"] {
        let pinned = pinned_rustc(cwd.as_path(), query)?;
        let output = crab(&[query], cwd.as_path())?;
        let stderr = String::from_utf8_lossy(&output.stderr);
        assert_eq!(output.status.code(), Some(0), "{query}: {stderr}");
        assert_eq!(output.stdout, pinned.stdout, "{query}");
        assert_eq!(stderr, "", "{query}");
    }
    Ok(())
}

#[test]
fn every_version_query_is_answered_by_the_pinned_compiler() -> io::Result<()> {
    check_every_version_query_is_answered_by_the_pinned_compiler()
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

    let cwd = scratch::directory("refusals")?;
    for (args, status, line) in cases {
        let output = crab(&args, cwd.as_path())?;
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
    assert_eq!(fs::read_dir(cwd.as_path())?.count(), 0);
    Ok(())
}

#[test]
fn every_refusal_prints_its_diagnostic_and_one_receipt_and_writes_no_file() -> io::Result<()> {
    check_every_refusal_prints_its_diagnostic_and_one_receipt_and_writes_no_file()
}

fn check_the_receipt_pin_is_the_digest_of_the_pinned_rustc_version() -> io::Result<()> {
    let cwd = scratch::directory("pin")?;
    let version = pinned_rustc(cwd.as_path(), "-vV")?.stdout;

    let output = crab(&["repl"], cwd.as_path())?;

    let stderr = String::from_utf8_lossy(&output.stderr);
    let pin = format!("\"pin\":\"{}\"", Digest::of(&version).to_hex());
    assert!(stderr.contains(&pin), "{stderr}");
    Ok(())
}

#[test]
fn the_receipt_pin_is_the_digest_of_the_pinned_rustc_version() -> io::Result<()> {
    check_the_receipt_pin_is_the_digest_of_the_pinned_rustc_version()
}

fn offline_project(name: &str) -> io::Result<impl Deref<Target = PathBuf>> {
    let project = scratch::directory(name)?;
    fs::create_dir_all(project.join("src"))?;
    fs::write(
        project.join("Cargo.toml"),
        "[package]\nname = \"app\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    fs::write(project.join("src/main.rs"), "fn main() {}\n")?;
    Ok(project)
}

fn blocked_destination(path: &Path) -> io::Result<PathBuf> {
    fs::create_dir_all(path)?;
    let sentinel = path.join("sentinel");
    fs::write(&sentinel, b"sentinel\n")?;
    Ok(sentinel)
}

fn failure_receipt(output: Output, destination: &Path) -> io::Result<ReceiptId> {
    assert_eq!(output.status.code(), Some(101));
    assert_eq!(output.stdout, b"");
    let stderr = String::from_utf8(output.stderr).map_err(io::Error::other)?;
    let expected_path = destination.display().to_string();
    let diagnostic = format!(
        "crab: StoreWriteFailed: store write failed at {expected_path}: check free space and write access"
    );
    assert!(stderr.ends_with('\n'), "{stderr}");
    let mut lines = stderr.lines().rev();
    let receipt = lines
        .next()
        .ok_or_else(|| io::Error::other("missing receipt"))?;
    assert_eq!(lines.next(), Some(diagnostic.as_str()), "{stderr}");
    assert!(
        !lines.any(|line| line.starts_with('{') || line.starts_with("crab:")),
        "{stderr}"
    );
    assert_eq!(canonical_by_jq(receipt)?, receipt, "{stderr}");
    let parsed: Receipt<Saved> =
        canonical::from_slice(receipt.as_bytes()).map_err(io::Error::other)?;
    assert!(matches!(parsed.id(), ReceiptId::Command { .. }));
    assert_eq!(parsed.store_failure(), Some(expected_path.as_str()));
    Ok(parsed.id())
}

fn check_unwritable_policy_destination_names_the_policy_in_the_receipt() -> io::Result<()> {
    let project = offline_project("policy_destination_project")?;
    let target = project.join("target");
    let policy = target.join("crabinary").join("policy");
    let sentinel = blocked_destination(&policy)?;
    fs::create_dir_all(target.join("crabinary/receipts"))?;
    let args = ["build", "--offline", "--target-dir", "target"];
    let output = crab(&args, project.as_path())?;
    assert!(output.stderr.starts_with(b"crab: StoreWriteFailed:"));
    failure_receipt(output, &policy)?;
    assert_eq!(fs::read(&sentinel)?, b"sentinel\n");
    assert!(!target.join("debug/app").exists());
    Ok(())
}

#[test]
fn unwritable_policy_destination_names_the_policy_in_the_receipt() -> io::Result<()> {
    check_unwritable_policy_destination_names_the_policy_in_the_receipt()
}

fn block_command_receipt(receipts: &Path) -> io::Result<(PathBuf, ReceiptId)> {
    let entries = fs::read_dir(receipts)?.collect::<Result<Vec<_>, _>>()?;
    assert_eq!(entries.len(), 1);
    let path = entries[0].path();
    let parsed: Receipt<Saved> =
        canonical::from_slice(&fs::read(&path)?).map_err(io::Error::other)?;
    let ReceiptId::Command { request_digest } = parsed.id() else {
        return Err(io::Error::other("expected command receipt"));
    };
    assert_eq!(
        path,
        receipts.join(format!("{}.json", request_digest.digest().to_hex()))
    );
    fs::remove_file(&path)?;
    blocked_destination(&path)?;
    Ok((path, parsed.id()))
}

fn check_receipt_rename_preserves_the_destination() -> io::Result<()> {
    let project = offline_project("receipt_destination_project")?;
    let args = [
        "build",
        "--offline",
        "--bin",
        "absent",
        "--target-dir",
        "target",
    ];
    let receipts = project.join("target/crabinary/receipts");
    let first = crab(&args, project.as_path())?;
    assert_eq!(first.status.code(), Some(101));
    assert_eq!(first.stdout, b"");
    assert!(!String::from_utf8_lossy(&first.stderr).contains("StoreWriteFailed"));
    let (path, id) = block_command_receipt(&receipts)?;
    let output = crab(&args, project.as_path())?;
    assert_eq!(failure_receipt(output, &path)?, id);
    assert_eq!(fs::read(path.join("sentinel"))?, b"sentinel\n");
    assert!(project.join("target/crabinary/policy").is_file());
    assert_eq!(fs::read_dir(receipts)?.count(), 1);
    Ok(())
}

#[test]
fn receipt_rename_preserves_the_destination() -> io::Result<()> {
    check_receipt_rename_preserves_the_destination()
}
