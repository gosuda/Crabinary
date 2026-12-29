//! Compiler-role compatibility with the pinned compiler (D8, D22).

#[path = "adapter_entry/dependency.rs"]
mod dependency;
#[path = "adapter_entry/features.rs"]
mod features;
#[path = "adapter_entry/options.rs"]
mod options;
#[cfg(unix)]
#[path = "adapter_entry/queries.rs"]
mod queries;
#[path = "adapter_entry/response_outputs.rs"]
mod response_outputs;
mod scratch;
#[path = "adapter_entry/terminator.rs"]
mod terminator;

use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

fn toolchain_rustc() -> PathBuf {
    platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustc")
}

fn role(root: &Path) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crab"));
    command
        .current_dir(root)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_STORE", root.join("store"))
        .env("XDG_STATE_HOME", root.join("state"))
        .env_remove("CRABINARY_FORCE_LANE")
        .env_remove("CRABINARY_CANDIDATE_FD")
        .env_remove("CRABINARY_REPORT_FD")
        .env_remove("CRABINARY_RESTART")
        .env_remove("CRABINARY_ADAPTER_COPY")
        .env_remove("CRABINARY_REQUEST_POLICY")
        .env_remove("CRABINARY_RECEIPTS");
    command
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

fn metadata_scratch() -> io::Result<PathBuf> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("adapter-entry-metadata");
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir)?;
    std::fs::write(dir.join("unit.rs"), "pub fn value() -> u32 {\n    7\n}\n")?;
    Ok(dir)
}

fn metadata_arguments(source: &Path, out: &Path) -> Vec<OsString> {
    let mut arguments: Vec<OsString> = ["--crate-name", "q", "--edition=2024"]
        .iter()
        .map(OsString::from)
        .collect();
    arguments.push(source.into());
    for argument in ["--crate-type", "lib", "--emit=metadata", "-o"] {
        arguments.push(argument.into());
    }
    arguments.push(out.into());
    arguments
}

fn checked(mut command: Command) -> io::Result<()> {
    let status = command.status()?;
    if status.success() {
        return Ok(());
    }
    Err(io::Error::other(format!(
        "{command:?} failed with {status}"
    )))
}

fn run_rustc(dir: &Path, out: &Path) -> io::Result<()> {
    let mut command = Command::new(toolchain_rustc());
    command.args(metadata_arguments(&dir.join("unit.rs"), out));
    command.current_dir(dir);
    checked(command)
}

fn run_role(dir: &Path, out: &Path) -> io::Result<()> {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crab"));
    command
        .args(metadata_arguments(&dir.join("unit.rs"), out))
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_STORE", dir.join("store"))
        .current_dir(dir);
    checked(command)
}

fn check_role_metadata_matches_pinned_rustc() -> io::Result<()> {
    let dir = metadata_scratch()?;
    let path = dir.join("unit.rmeta");
    run_role(&dir, &path)?;
    let role_bytes = std::fs::read(&path)?;
    std::fs::remove_file(&path)?;
    run_rustc(&dir, &path)?;
    let reference_bytes = std::fs::read(&path)?;
    if role_bytes != reference_bytes {
        return Err(io::Error::other(format!(
            "role metadata has {} bytes and pinned rustc has {}",
            role_bytes.len(),
            reference_bytes.len()
        )));
    }
    Ok(())
}

#[test]
fn role_metadata_matches_pinned_rustc() -> io::Result<()> {
    check_role_metadata_matches_pinned_rustc()
}

/// A scratch holding a one-function library and an authority whose ledger does
/// not parse, so the ordinary grant view is empty under any shipped table
/// (D20).
fn ungranted_scratch() -> io::Result<PathBuf> {
    let dir = Path::new(env!("CARGO_TARGET_TMPDIR")).join("adapter-entry-forced-reference");
    let _ = std::fs::remove_dir_all(&dir);
    let authority = dir.join("state/crabinary/authority");
    std::fs::create_dir_all(&authority)?;
    std::fs::create_dir_all(dir.join("out"))?;
    std::fs::write(authority.join("revocations"), "not a ledger\n")?;
    std::fs::write(dir.join("unit.rs"), "pub fn value() -> u32 {\n    7\n}\n")?;
    Ok(dir)
}

fn check_forced_reference_without_descriptor_misses() -> io::Result<()> {
    let dir = ungranted_scratch()?;
    let output = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["--crate-name", "unit", "--crate-type=lib", "--emit=link"])
        .arg("--out-dir")
        .arg(dir.join("out"))
        .arg(dir.join("unit.rs"))
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_FORCE_LANE", "ReferenceCode")
        .env_remove("CRABINARY_CANDIDATE_FD")
        .env_remove("CRABINARY_REPORT_FD")
        .env_remove("CRABINARY_RESTART")
        .env("CRABINARY_STORE", dir.join("store"))
        .env("XDG_STATE_HOME", dir.join("state"))
        .current_dir(&dir)
        .output()?;
    let stderr = String::from_utf8_lossy(&output.stderr);
    if output.status.code() != Some(101)
        || !stderr.starts_with(r#"{"miss":{"capability":"generate.core","#)
    {
        return Err(io::Error::other(format!(
            "expected a generate.core miss, got {} with stderr {stderr:?}",
            output.status
        )));
    }
    Ok(())
}

#[test]
fn forced_reference_role_without_descriptor_checks_the_ordinary_grant_view() -> io::Result<()> {
    check_forced_reference_without_descriptor_misses()
}
