//! The recorded build of one crate case.

use std::path::Path;
use std::process::{Command, Output};

use super::detect::missed;
use super::order::dependency_order;
use super::output::Build;
use super::package::Package;
use super::record::{self, Invocation, RECORD_DIR};
use super::replay::REFERENCE_LIMIT;
use super::run::Tools;
use crate::failure::Failure;
use crate::generate::execution::CONTROL;
use crate::generate::process::{outcome, run_within};
use crate::run::{Lane, Outcome};

/// The build that pinned Cargo reports.
fn built(command: &mut Command) -> Result<Build, Failure> {
    let compiled = run_within(command, None, REFERENCE_LIMIT)?;
    if !compiled.status.success() {
        return Err(Failure::tool(format!(
            "the reference build fails: {}",
            String::from_utf8_lossy(&compiled.stderr)
        )));
    }
    Build::parse(&String::from_utf8_lossy(&compiled.stdout))
}

/// Builds the package with pinned Cargo and records its compile invocations.
pub(super) fn record_build(
    tools: &Tools,
    package: &Package,
    scratch: &Path,
) -> Result<(Build, Vec<Invocation>), Failure> {
    let records = scratch.join("records");
    std::fs::create_dir_all(&records).map_err(|error| Failure::at(&records, error))?;
    let recorder = scratch.join("record.sh");
    record::install(&recorder)?;
    let mut command = tools.cargo_test(package, scratch)?;
    command
        .args(["-j", "1"])
        .env("RUSTC_WRAPPER", &recorder)
        .env(RECORD_DIR, &records)
        .env("CARGO_INCREMENTAL", "0");
    for name in CONTROL.iter().chain(&["CARGO_MAKEFLAGS", "MAKEFLAGS"]) {
        command.env_remove(name);
    }
    let build = built(&mut command)?;
    Ok((build, dependency_order(record::invocations(&records)?)?))
}

/// The replay outcome for a unit, refused if recording missed it.
pub(super) fn refused(unit: &str, output: &Output) -> Outcome {
    let detail = missed(output).map_or_else(
        || failure_line(&output.stderr).unwrap_or_else(|| output.status.to_string()),
        |capability| format!("miss {}", String::from(capability)),
    );
    outcome(
        output.status,
        Lane::ProductCode,
        format!("{unit}: {detail}"),
    )
}

fn failure_line(stderr: &[u8]) -> Option<String> {
    let text = String::from_utf8_lossy(stderr);
    let truncated = |line: &str| -> String {
        line.trim()
            .char_indices()
            .take_while(|(index, _)| *index < 200)
            .map(|(_, character)| character)
            .collect()
    };
    for line in text.lines() {
        if line.contains("\"level\":\"error\"") && !line.contains("aborting due to") {
            return json_message(line).or_else(|| Some(truncated(line)));
        }
    }
    for line in text.lines().rev() {
        let trimmed = line.trim();
        if trimmed.is_empty() {
            continue;
        }
        return Some(truncated(line));
    }
    None
}

fn json_message(line: &str) -> Option<String> {
    let rest = line.split_once("\"message\":\"")?.1;
    let message = rest.split_once('"')?.0;
    Some(
        message
            .char_indices()
            .take_while(|(index, _)| *index < 200)
            .map(|(_, character)| character)
            .collect(),
    )
}
