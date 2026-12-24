//! `crab doctor`: the shipped grants, the pin and the host tools.

use std::ffi::OsStr;
use std::fmt::Write as _;
use std::fs;
use std::path::Path;
use std::process::Command;

use platform::artifact;
use platform::host;
use receipt::digest::Digest;
use receipt::grant::{Grant, GrantTable};

const COMPONENTS: [&str; 9] = [
    "rustc",
    "cargo",
    "rust-std",
    "rustc-dev",
    "rust-src",
    "llvm-tools-preview",
    "clippy-preview",
    "rustfmt-preview",
    "rust-analyzer-preview",
];

/// What `doctor` found.
pub struct Report {
    /// The grant, item and version lines.
    pub stdout: String,
    /// The label of the first failed item or version line.
    pub failed: Option<String>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum State {
    Ok,
    Missing,
    Differs,
}

impl State {
    fn present(present: bool) -> State {
        if present { State::Ok } else { State::Missing }
    }

    fn name(self) -> &'static str {
        match self {
            State::Ok => "ok",
            State::Missing => "missing",
            State::Differs => "differs",
        }
    }
}

impl Report {
    fn line(&mut self, label: &str, text: &str, passed: bool) {
        let _ = writeln!(self.stdout, "{label}: {text}");
        if !passed && self.failed.is_none() {
            self.failed = Some(label.to_owned());
        }
    }

    fn item(&mut self, label: &str, state: State) {
        self.line(label, state.name(), state == State::Ok);
    }
}

/// Runs every check. `grants` are the rows of `table` that bind in this build,
/// and `effective` are those of `grants` that no revocation names.
pub fn run(table: &GrantTable, grants: &[Grant], effective: &[Grant]) -> Report {
    eprintln!(
        "{}",
        embedded_line(crate::ADAPTER_DIGEST, Digest::of(crate::GRANTS).to_hex())
    );
    let mut report = Report {
        stdout: grant_lines(table, grants, effective),
        failed: None,
    };
    check_pin(&mut report, &host::pin_directory());
    check_tools(&mut report);
    report
}

fn grant_lines(table: &GrantTable, grants: &[Grant], effective: &[Grant]) -> String {
    let mut lines = String::new();
    for (capability, target) in table.capability_targets() {
        let named = |rows: &[Grant]| {
            rows.iter()
                .any(|grant| grant.capability() == capability && grant.binding().target() == target)
        };
        let state = match (named(grants), named(effective)) {
            (false, _) => "unbound",
            (true, false) => "revoked",
            (true, true) => "granted",
        };
        let _ = writeln!(
            lines,
            "grant {}@{target}: {state}",
            String::from(capability.clone())
        );
    }
    lines
}

fn embedded_line(
    adapter_digest: impl std::fmt::Display,
    grants_digest: impl std::fmt::Display,
) -> String {
    format!("embedded adapter {adapter_digest} grants {grants_digest}")
}

fn check_pin(report: &mut Report, pin: &Path) {
    let lib = pin.join("lib");
    let rustlib = lib.join("rustlib");
    let target = artifact::target_dir(pin, host::HOST_TRIPLE);
    report.item("version", version_state(pin));
    let installed = fs::read_to_string(rustlib.join("components")).unwrap_or_default();
    for component in COMPONENTS {
        let component = host::component(component);
        let found = installed.lines().any(|line| line == component);
        report.item(&format!("component {component}"), State::present(found));
    }
    let driver = has_file(
        &lib,
        &artifact::pinned_driver_prefix(),
        artifact::DYNAMIC_LIBRARY_EXTENSION,
    );
    report.item("librustc_driver", State::present(driver));
    let std = has_file(&target.join("lib"), "libstd-", ".rlib");
    report.item("std", State::present(std));
    let linker = target
        .join("bin")
        .join(artifact::executable_name("rust-lld"))
        .is_file();
    report.item("rust-lld", State::present(linker));
}

/// Compares the channel manifest with line 1 of the pinned `rustc -vV`.
fn version_state(pin: &Path) -> State {
    let manifest = pin.join("lib/rustlib/multirust-channel-manifest.toml");
    let Ok(manifest) = fs::read_to_string(manifest) else {
        return State::Missing;
    };
    let value = manifest
        .lines()
        .skip_while(|line| *line != "[pkg.rustc]")
        .find_map(|line| line.strip_prefix("version = \""))
        .and_then(|rest| rest.split_once('"'));
    let Some((value, _)) = value else {
        return State::Missing;
    };
    match first_line(
        &pin.join("bin").join(artifact::executable_name("rustc")),
        "-vV",
    ) {
        None => State::Missing,
        Some(line) if line.strip_prefix("rustc ") == Some(value) => State::Ok,
        Some(_) => State::Differs,
    }
}

fn has_file(directory: &Path, prefix: &str, suffix: &str) -> bool {
    let Ok(entries) = fs::read_dir(directory) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with(prefix) && name.ends_with(suffix) && entry.path().is_file()
    })
}

/// Line 1 of standard output, when the program exits 0 and the line is not empty.
fn first_line(program: &Path, argument: impl AsRef<OsStr>) -> Option<String> {
    let output = Command::new(program).arg(argument).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?;
    (output.status.success() && !line.is_empty()).then(|| line.to_owned())
}

fn check_tools(report: &mut Report) {
    for tool in ["cc", "readelf"] {
        report.item(
            tool,
            State::present(artifact::executable_on_path(tool).is_some()),
        );
    }
    for tool in ["timeout", "readelf", "jq"] {
        let line = artifact::executable_on_path(tool)
            .and_then(|program| first_line(&program, "--version"));
        let passed = line
            .as_deref()
            .is_some_and(|line| tool != "jq" || jq_is_recent(line));
        let text = line.as_deref().unwrap_or("missing");
        report.line(&format!("{tool} version"), text, passed);
    }
}

/// Whether the line is `jq-<major>.<minor>.<patch>` of 1.8.2 or later (D50).
fn jq_is_recent(line: &str) -> bool {
    let number = |field: &str| {
        field
            .bytes()
            .all(|byte| byte.is_ascii_digit())
            .then(|| field.parse::<u64>().ok())
            .flatten()
    };
    let Some(version) = line.strip_prefix("jq-") else {
        return false;
    };
    let fields: Vec<Option<u64>> = version.split('.').map(number).collect();
    match fields[..] {
        [Some(major), Some(minor), Some(patch)] => (major, minor, patch) >= (1, 8, 2),
        _ => false,
    }
}

#[cfg(test)]
mod tests;
