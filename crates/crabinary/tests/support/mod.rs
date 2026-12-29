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

pub(crate) fn fake_cargo(cwd: &Path, variable: &str) -> io::Result<PathBuf> {
    const FINISHED: &str = r#"{"reason":"build-finished","success":true}"#;
    #[cfg(unix)]
    let (cargo, script) = (
        cwd.join("cargo"),
        format!("#!/bin/sh\nprintf started > \"${variable}\"\nprintf '%s\\n' '{FINISHED}'\n"),
    );
    #[cfg(windows)]
    let (cargo, script) = (
        cwd.join("cargo.cmd"),
        format!(
            "@<nul set /p \"=started\" > \"%{variable}%\"\r\n@echo {FINISHED}\r\n@exit /b 0\r\n"
        ),
    );
    fs::write(&cargo, script)?;
    platform::fs::mark_executable(&cargo)?;
    Ok(cargo)
}

pub(crate) fn write_target_stdlib(rustup: &Path, target: &str) -> io::Result<()> {
    let library = platform::artifact::target_library_dir(&platform::host::pin_in(rustup), target);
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
