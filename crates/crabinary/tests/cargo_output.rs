//! Cargo output forwarded through the built `crab`: a descendant that sets `O_APPEND` on the shared file must not stop the copy.

use std::fs::{self, File};
use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

const WRITER_THAT_RUNS_MAKE_MID_COPY: &str = r#"use std::io::Write as _;
use std::process::{Command, Stdio};

fn main() {
    let mut out = std::io::stdout();
    let mut make = Command::new("make");
    make.arg("--version").stdout(Stdio::null());
    let mut child = make.spawn().unwrap();
    out.write_all(&vec![b'x'; 1 << 20]).unwrap();
    out.flush().unwrap();
    assert!(child.wait().unwrap().success());
    out.write_all(b"\nwritten-after-make\n").unwrap();
}
"#;

fn writer_package() -> io::Result<PathBuf> {
    let package = Path::new(env!("CARGO_TARGET_TMPDIR")).join("cargo-output");
    let _ = fs::remove_dir_all(&package);
    fs::create_dir_all(package.join("src"))?;
    fs::create_dir_all(package.join("tests"))?;
    fs::write(
        package.join("Cargo.toml"),
        "[package]\nname = \"cargo-output\"\nversion = \"0.1.0\"\nedition = \"2024\"\n[workspace]\n\
         [[test]]\nname = \"writer\"\nharness = false\n",
    )?;
    fs::write(package.join("src/lib.rs"), "")?;
    fs::write(
        package.join("tests/writer.rs"),
        WRITER_THAT_RUNS_MAKE_MID_COPY,
    )?;
    Ok(package)
}

fn check_output_survives_a_descendant_that_sets_o_append() -> io::Result<()> {
    let package = writer_package()?;
    let log = package.join("log");
    let file = File::create(&log)?;
    let status = Command::new(env!("CARGO_BIN_EXE_crab"))
        .args(["test", "--offline"])
        .current_dir(&package)
        .env("CARGO_TARGET_DIR", package.join("target"))
        .env("CRABINARY_STORE", package.join("store"))
        .env("XDG_STATE_HOME", package.join("state"))
        .stdout(file.try_clone()?)
        .stderr(file)
        .status()?;
    let output = String::from_utf8_lossy(&fs::read(&log)?).replace(&"x".repeat(1 << 20), "<MiB>");
    if status.code() != Some(0) || !output.contains("<MiB>\nwritten-after-make\n") {
        return Err(io::Error::other(format!("{status}:\n{output}")));
    }
    Ok(())
}

#[test]
fn output_survives_a_descendant_that_sets_o_append() -> io::Result<()> {
    check_output_survives_a_descendant_that_sets_o_append()
}
