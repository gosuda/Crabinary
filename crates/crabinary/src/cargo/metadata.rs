//! Pinned-Cargo `metadata` adapter for authoritative workspace and target-directory resolution.

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use super::REMOVED_VARIABLES;

#[derive(Deserialize)]
struct CargoMetadataPaths {
    workspace_root: String,
    target_directory: String,
}

pub(super) fn query_workspace_and_target_dir(
    before_dash: &[OsString],
    cwd: &Path,
) -> Option<(PathBuf, PathBuf)> {
    let mut cmd = Command::new(pinned_cargo_executable());
    cmd.current_dir(cwd)
        .args(["metadata", "--format-version", "1", "--no-deps", "--offline"])
        .args(forwarded_metadata_args(before_dash))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in REMOVED_VARIABLES {
        cmd.env_remove(name);
    }
    let pinned_rustc =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustc");
    if pinned_rustc.is_file() {
        cmd.env("RUSTC", pinned_rustc);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let parsed: CargoMetadataPaths = sonic_rs::from_slice(&output.stdout).ok()?;
    Some((
        PathBuf::from(parsed.workspace_root),
        PathBuf::from(parsed.target_directory),
    ))
}

fn pinned_cargo_executable() -> PathBuf {
    let pinned =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "cargo");
    if pinned.is_file() {
        pinned
    } else {
        PathBuf::from("cargo")
    }
}

fn forwarded_metadata_args(before_dash: &[OsString]) -> Vec<OsString> {
    let mut out = Vec::new();
    let mut idx = 0;
    while idx < before_dash.len() {
        idx += forward_one_arg(before_dash, idx, &mut out);
    }
    out
}

fn forward_one_arg(before_dash: &[OsString], idx: usize, out: &mut Vec<OsString>) -> usize {
    let Some(text) = before_dash[idx].to_str() else {
        return 1;
    };
    if matches!(text, "--manifest-path" | "--config" | "-Z") {
        if let Some(val) = before_dash.get(idx + 1) {
            out.push(before_dash[idx].clone());
            out.push(val.clone());
            return 2;
        }
        return 1;
    }
    if text.starts_with("--manifest-path=")
        || text.starts_with("--config=")
        || (text.starts_with("-Z") && text.len() > 2)
    {
        out.push(before_dash[idx].clone());
    }
    1
}
