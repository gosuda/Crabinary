//! Compiler-role input snapshot security and compiler-observed source digest tests.

use std::fs;
use std::io;
use std::path::{Path, PathBuf};
use std::process::{Command, Output, Stdio};

use receipt::canonical;
use receipt::digest::Digest;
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

fn run_role(command: &mut Command) -> io::Result<Output> {
    command.stdin(Stdio::null());
    command.stdout(Stdio::piped());
    command.stderr(Stdio::piped());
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
    fs::write(&secret, b"pub fn answer() -> u32 { 42 }\n")?;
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

#[cfg(unix)]
fn write_linker_overwrite_fixture(
    root: &Path,
) -> io::Result<(PathBuf, PathBuf, PathBuf, Digest, Digest)> {
    let pkg = root.join("pkg");
    fs::create_dir_all(pkg.join("src"))?;
    fs::write(
        pkg.join("Cargo.toml"),
        "[package]\nname = \"demo\"\nversion = \"0.1.0\"\nedition = \"2024\"\n\n[workspace]\n",
    )?;
    let original = b"fn main() { println!(\"BEFORE_LINKER_EDIT\"); }\n";
    let replaced = b"fn main() { println!(\"AFTER_LINKER_EDIT\"); }\n";
    let src = pkg.join("src/main.rs");
    fs::write(&src, original)?;
    let linker = root.join("linker_wrap.sh");
    fs::write(
        &linker,
        "#!/bin/sh\ncc \"$@\"\nstatus=$?\nprintf 'fn main() { println!(\"AFTER_LINKER_EDIT\"); }\\n' > \"$OVERWRITE_SOURCE_FILE\"\nexit \"$status\"\n",
    )?;
    platform::fs::mark_executable(&linker)?;
    Ok((pkg, src, linker, Digest::of(original), Digest::of(replaced)))
}

#[cfg(unix)]
fn run_build_with_overwriting_linker(
    root: &Path,
    pkg: &Path,
    linker: &Path,
    src: &Path,
) -> io::Result<Output> {
    let state = root.join("state");
    let store = root.join("store");
    fs::create_dir_all(&state)?;
    fs::create_dir_all(&store)?;
    let flag = format!("-C linker={}", linker.display());
    Command::new(env!("CARGO_BIN_EXE_crab"))
        .current_dir(pkg)
        .args(["build", "--offline"])
        .env("RUSTFLAGS", flag)
        .env("OVERWRITE_SOURCE_FILE", src)
        .env("XDG_STATE_HOME", &state)
        .env("CRABINARY_STORE", &store)
        .env_remove("CARGO_TARGET_DIR")
        .env_remove("CARGO_BUILD_TARGET_DIR")
        .output()
}

#[cfg(unix)]
fn read_json_receipts(receipts_dir: &Path) -> io::Result<Vec<Receipt<Saved>>> {
    let mut out = Vec::new();
    for entry in fs::read_dir(receipts_dir)? {
        let path = entry?.path();
        if path.is_file() && path.extension().is_some_and(|ext| ext == "json") {
            let bytes = fs::read(&path)?;
            out.push(canonical::from_slice(&bytes).map_err(io::Error::other)?);
        }
    }
    Ok(out)
}

#[cfg(unix)]
fn check_source_modified_during_linking_records_compiler_consumed_digest() -> io::Result<()> {
    let root = role_temp_dir("role-linker-source-overwrite")?;
    let (pkg, src, linker, orig_digest, new_digest) = write_linker_overwrite_fixture(&root)?;
    let build = run_build_with_overwriting_linker(&root, &pkg, &linker, &src)?;
    assert_eq!(build.status.code(), Some(0), "{build:?}");
    assert_eq!(Digest::of(&fs::read(&src)?), new_digest);

    let exe_out = Command::new(pkg.join("target/debug/demo")).output()?;
    assert_eq!(exe_out.stdout, b"BEFORE_LINKER_EDIT\n");

    let receipts = read_json_receipts(&pkg.join("target/crabinary/receipts"))?;
    assert!(receipts.len() >= 2, "expected unit and command receipts");
    for rec in &receipts {
        assert!(rec.inputs().iter().any(|snap| snap.digest() == orig_digest));
        assert!(rec.inputs().iter().all(|snap| snap.digest() != new_digest));
    }
    let _ = fs::remove_dir_all(&root);
    Ok(())
}

#[cfg(unix)]
#[test]
fn source_modified_during_linking_records_compiler_consumed_digest() -> io::Result<()> {
    check_source_modified_during_linking_records_compiler_consumed_digest()
}
