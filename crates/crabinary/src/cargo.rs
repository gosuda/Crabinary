//! Running the five S1 Cargo commands through the compiler role.

use std::ffi::OsString;
use std::process::Command;

const REMOVED_VARIABLES: [&str; 6] = [
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_RESTART",
    "CRABINARY_ADAPTER_COPY",
    "CRABINARY_REPORT_FD",
    "CRABINARY_REQUEST_POLICY",
];

const WRAPPER_VARIABLES: [&str; 4] = [
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTC_WRAPPER",
];

fn ignored_wrappers() -> Vec<&'static str> {
    let mut wrappers: Vec<&'static str> = WRAPPER_VARIABLES
        .into_iter()
        .filter(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
        .collect();
    wrappers.sort_unstable();
    wrappers
}

/// Runs the requested Cargo command with `crab` as `RUSTC`.
/// The D51 policy snapshot is set when computable.
pub fn run(args: &[OsString], policy: Option<&str>) -> std::io::Result<u8> {
    let wrappers = ignored_wrappers();
    if !wrappers.is_empty() {
        eprintln!(
            "crab: warning: ignored compiler wrapper: {}",
            wrappers.join(",")
        );
    }
    let crab = std::env::current_exe()?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut child = Command::new(cargo);
    child.args(args);
    child.env("RUSTC", &crab);
    child.env("CRABINARY_ROLE", "compiler");
    child.env("CARGO_CACHE_RUSTC_INFO", "0");
    child.env("RUSTC_WRAPPER", "");
    child.env("RUSTC_WORKSPACE_WRAPPER", "");
    for name in REMOVED_VARIABLES {
        child.env_remove(name);
    }
    if let Some(policy) = policy {
        child.env("CRABINARY_REQUEST_POLICY", policy);
    }
    let status = child.status()?;
    Ok(u8::try_from(status.code().unwrap_or(101)).unwrap_or(101))
}
