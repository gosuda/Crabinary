//! Shared fixtures of the executable integration tests.

use std::fs;
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

pub(crate) fn empty_directory(name: &str) -> io::Result<PathBuf> {
    let directory = PathBuf::from(env!("CARGO_TARGET_TMPDIR")).join(name);
    if directory.exists() {
        fs::remove_dir_all(&directory)?;
    }
    fs::create_dir_all(&directory)?;
    Ok(directory)
}

pub(crate) fn write_executable(path: &Path, text: &str) -> io::Result<()> {
    fs::write(path, text)?;
    let mut permissions = fs::metadata(path)?.permissions();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        permissions.set_mode(0o755);
    }
    fs::set_permissions(path, permissions)
}

pub(crate) fn fake_cargo(cwd: &Path, variable: &str) -> io::Result<PathBuf> {
    let cargo = cwd.join("cargo");
    write_executable(
        &cargo,
        &format!("#!/bin/sh\nprintf started > \"${variable}\"\n"),
    )?;
    Ok(cargo)
}

pub(crate) fn write_target_stdlib(rustup: &Path, target: &str) -> io::Result<()> {
    let library = rustup.join(format!(
        "toolchains/1.100.1-x86_64-unknown-linux-gnu/lib/rustlib/{target}/lib"
    ));
    fs::create_dir_all(&library)?;
    fs::write(library.join("libstd-readiness.rlib"), b"std")
}

pub(crate) fn canonical_by_jq(json: &str) -> io::Result<String> {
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
