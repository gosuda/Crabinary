//! Shared compiler-role process fixtures.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Output, Stdio};

pub(crate) const CONTROL_VARIABLES: [&str; 6] = [
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_REPORT_FD",
    "CRABINARY_UNIT_KEY",
    "CRABINARY_RESTART",
    "CRABINARY_ADAPTER_COPY",
];

pub(crate) fn role_temp_dir(name: &str) -> io::Result<PathBuf> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory)?;
    }
    fs::create_dir_all(&directory)?;
    Ok(directory)
}

pub(crate) fn role_command(cwd: &Path, source_path: &Path, output: &Path) -> Command {
    role_command_with_panic(cwd, source_path, output, "abort")
}

pub(crate) fn role_command_with_panic(
    cwd: &Path,
    source_path: &Path,
    output: &Path,
    panic: &str,
) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crab"));
    command
        .args([
            "--crate-name",
            "sample",
            "--crate-type",
            "rlib",
            "--edition",
            "2024",
            "-C",
        ])
        .arg(format!("panic={panic}"))
        .args(["-C", "embed-bitcode=no", "-o"])
        .arg(output)
        .arg(source_path)
        .current_dir(cwd)
        .env("CRABINARY_ROLE", "compiler");
    for variable in CONTROL_VARIABLES {
        command.env_remove(variable);
    }
    command
}

fn write_child_stdin(child: &mut Child, input: Option<&[u8]>) -> io::Result<()> {
    let Some(bytes) = input else {
        return Ok(());
    };
    if let Some(mut pipe) = child.stdin.take() {
        match pipe.write_all(bytes) {
            Ok(()) => {}
            Err(error) if error.kind() == io::ErrorKind::BrokenPipe => {}
            Err(error) => return Err(error),
        }
    }
    Ok(())
}

pub(crate) fn run_with_stdin(command: &mut Command, input: Option<&[u8]>) -> io::Result<Output> {
    let stdin = if input.is_some() {
        Stdio::piped()
    } else {
        Stdio::null()
    };
    command.stdin(stdin);
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
    let mut child = command.spawn()?;
    write_child_stdin(&mut child, input)?;
    child.wait_with_output()
}

pub(crate) fn adapter_output_command(
    cwd: &Path,
    source_path: &Path,
    out_dir: &Path,
    receipts_dir: &Path,
) -> Command {
    let mut command = Command::new(env!("CARGO_BIN_EXE_crab"));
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

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn first_file(directory: &Path) -> io::Result<PathBuf> {
    for entry in fs::read_dir(directory)? {
        let path = entry?.path();
        if path.is_file() {
            return Ok(path);
        }
    }
    Err(io::Error::other("expected a materialized adapter file"))
}

#[cfg(any(target_os = "linux", target_os = "macos", windows))]
pub(crate) fn check_damaged_adapter_copy_is_not_repaired(
    cwd: &Path,
    source_path: &Path,
    blocked_store: &Path,
) -> io::Result<()> {
    let damaged = cwd.join(format!(
        "damaged-copy{}",
        platform::artifact::DYNAMIC_LIBRARY_EXTENSION
    ));
    fs::write(&damaged, b"tampered")?;
    let damaged_out = cwd.join("libdamaged.rlib");
    let mut bad = role_command(cwd, source_path, &damaged_out);
    bad.env("CRABINARY_ADAPTER_COPY", &damaged);
    bad.env("CRABINARY_STORE", blocked_store);
    let output = run_with_stdin(&mut bad, None)?;
    assert_eq!(output.status.code(), Some(101));
    let stderr = String::from_utf8_lossy(&output.stderr);
    assert!(stderr.starts_with("crab: AdapterDamaged: "), "{stderr}");
    assert_eq!(fs::read(&damaged)?, b"tampered");
    assert!(!damaged_out.exists());
    Ok(())
}
