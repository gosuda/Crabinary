//! Compiler-role input snapshot filtering for symlinked secret paths.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use receipt::canonical;
use receipt::receipt::Receipt;
use receipt::snapshot::Saved;

const CONTROL_VARIABLES: [&str; 6] = [
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_REPORT_FD",
    "CRABINARY_UNIT_KEY",
    "CRABINARY_RESTART",
    "CRABINARY_ADAPTER_COPY",
];

fn role_temp_dir(name: &str) -> io::Result<PathBuf> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory)?;
    }
    fs::create_dir_all(&directory)?;
    Ok(directory)
}

fn adapter_output_command(
    cwd: &Path,
    source_path: &Path,
    out_dir: &Path,
    receipts_dir: &Path,
) -> std::process::Command {
    let mut command = std::process::Command::new(env!("CARGO_BIN_EXE_crab"));
    command
        .args([
            "--crate-name",
            "sample",
            "--crate-type",
            "rlib",
            "--edition",
            "2024",
            "-C",
            "panic=abort",
            "-C",
            "embed-bitcode=no",
            "-C",
            "extra-filename=-current",
            "--out-dir",
        ])
        .arg(out_dir)
        .arg(source_path)
        .current_dir(cwd)
        .env("CRABINARY_ROLE", "compiler")
        .env("CRABINARY_RECEIPTS", receipts_dir);
    for variable in CONTROL_VARIABLES {
        command.env_remove(variable);
    }
    command
}

fn run_role(command: &mut std::process::Command) -> io::Result<std::process::Output> {
    command.stdin(std::process::Stdio::null());
    command.stdout(std::process::Stdio::piped());
    command.stderr(std::process::Stdio::piped());
    command.output()
}

fn first_file(directory: &Path) -> io::Result<PathBuf> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(io::Error::other("expected a materialized receipt file"))
}

fn write_symlinked_secret_fixture(cwd: &Path) -> io::Result<(PathBuf, PathBuf, PathBuf)> {
    let secret = cwd.join(".env");
    let alias = cwd.join("alias.rs");
    let out_dir = cwd.join("target/debug/out");
    let receipts_dir = cwd.join("target/crabinary/receipts");
    fs::create_dir_all(&out_dir)?;
    fs::create_dir_all(&receipts_dir)?;
    fs::write(
        &secret,
        b"pub fn answer() -> u32 { 42 }
",
    )?;
    platform::fs::symlink(&secret, &alias)?;
    Ok((alias, out_dir, receipts_dir))
}

fn read_first_receipt(receipts_dir: &Path) -> io::Result<Receipt<Saved>> {
    let receipt_path = first_file(receipts_dir)?;
    let bytes = fs::read(&receipt_path)?;
    canonical::from_slice(&bytes).map_err(io::Error::other)
}

fn check_symlinked_secret_inputs_are_filtered_by_target_name() -> io::Result<()> {
    let cwd = role_temp_dir("role-symlinked-secret-input")?;
    let (alias, out_dir, receipts_dir) = write_symlinked_secret_fixture(&cwd)?;
    let mut command = adapter_output_command(&cwd, &alias, &out_dir, &receipts_dir);
    let output = run_role(&mut command)?;
    assert_eq!(output.status.code(), Some(0), "{output:?}");
    let receipt = read_first_receipt(&receipts_dir)?;
    assert!(receipt.inputs().is_empty());
    Ok(())
}

#[test]
fn symlinked_secret_inputs_are_filtered_by_target_name() -> io::Result<()> {
    check_symlinked_secret_inputs_are_filtered_by_target_name()
}
