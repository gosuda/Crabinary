//! `crab doctor`: the shipped grants, the pin and the host tools.

use std::fmt::Write as _;
use std::path::Path;

use platform::artifact;
use platform::host;
use platform::readiness;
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
    let version = match readiness::pinned_rustc_version_state(pin) {
        readiness::PinVersionState::Matches => State::Ok,
        readiness::PinVersionState::Differs => State::Differs,
        readiness::PinVersionState::Missing => State::Missing,
    };
    report.item("version", version);
    let installed = readiness::installed_components(pin);
    for component in COMPONENTS {
        let component = host::component(component);
        let found = installed.iter().any(|line| line == &component);
        report.item(&format!("component {component}"), State::present(found));
    }
    report.item(
        "librustc_driver",
        State::present(readiness::pinned_driver_present(pin)),
    );
    let std = readiness::target_stdlib_present(pin, host::HOST_TRIPLE);
    report.item("std", State::present(std));
    let linker = readiness::host_rust_lld_present(pin);
    report.item("rust-lld", State::present(linker));
}

fn check_tools(report: &mut Report) {
    if let Some(inspector) = readiness::adapter_inspector(&host::pin_directory()) {
        report.item("llvm-readobj", State::present(inspector.is_file()));
    }
    for &tool in readiness::PATH_TOOLS {
        report.item(
            tool,
            State::present(artifact::executable_on_path(tool).is_some()),
        );
    }
    for &tool in readiness::VERSIONED_TOOLS {
        let line = readiness::tool_version_line(tool);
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
