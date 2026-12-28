//! The Git reads of the version, measurement and expiry rules.

use std::path::Path;
use std::process::Command;

use crate::failure::Failure;

pub(super) const BASE: &str = "origin/main";

/// Standard output of one successful Git command.
pub(super) fn run(root: &Path, args: &[&str]) -> Result<String, Failure> {
    let failure = |detail: String| Failure::tool(format!("git {}: {detail}", args.join(" ")));
    let mut command = Command::new("git");
    for (name, _) in std::env::vars_os() {
        if name.to_string_lossy().starts_with("GIT_") {
            command.env_remove(&name);
        }
    }
    let null_device = platform::fs::null_device();
    let excludes = format!("core.excludesFile={}", null_device.display());
    let output = command
        .env("GIT_CONFIG_GLOBAL", null_device)
        .env("GIT_CONFIG_NOSYSTEM", "1")
        .arg("-C")
        .arg(root)
        .args(["-c", "core.quotepath=off", "-c", excludes.as_str()])
        .args(args)
        .output()
        .map_err(|error| failure(error.to_string()))?;
    if !output.status.success() {
        return Err(failure(
            String::from_utf8_lossy(&output.stderr).trim().to_string(),
        ));
    }
    String::from_utf8(output.stdout).map_err(|error| failure(error.to_string()))
}

/// Whether the base revision holds this path.
pub(super) fn holds(root: &Path, path: &str) -> Result<bool, Failure> {
    Ok(!run(root, &["ls-tree", "--name-only", BASE, "--", path])?.is_empty())
}

/// The base copy of a file, or `None` if the base does not hold it.
pub(super) fn show(root: &Path, path: &str) -> Result<Option<String>, Failure> {
    if !holds(root, path)? {
        return Ok(None);
    }
    run(root, &["show", &format!("{BASE}:./{path}")]).map(Some)
}
