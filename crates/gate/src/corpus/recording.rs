//! The recorded build of one crate case.

use std::path::Path;
use std::process::{Command, Output};

use serde::Deserialize;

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
            return rendered(line)
                .or_else(|| json_message(line))
                .or_else(|| Some(truncated(line)));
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

const HEAD: usize = 300;
const TAIL: usize = 900;
const ELISION: &str = "...";

#[derive(Deserialize)]
struct Diagnostic {
    rendered: Option<String>,
}

/// The compiler's human text as one line, without its colour sequences.
fn rendered(line: &str) -> Option<String> {
    let text = sonic_rs::from_str::<Diagnostic>(line).ok()?.rendered?;
    let mut parts = text.split('\u{1b}');
    let first = parts.next().unwrap_or_default().to_owned();
    let plain = parts.fold(first, |mut plain, part| {
        plain.push_str(part.split_once('m').map_or(part, |(_, rest)| rest));
        plain
    });
    let escaped = plain.trim_end().replace('\r', "\\r").replace('\n', "\\n");
    Some(bounded(escaped))
}

/// Elides the middle of a long text: the head holds the summary, and the linker's
/// own lines follow its long command at the tail.
fn bounded(text: String) -> String {
    if text.len() <= HEAD + TAIL {
        return text;
    }
    let head = text.floor_char_boundary(HEAD);
    let tail = text.ceil_char_boundary(text.len() - TAIL + ELISION.len());
    format!("{}{ELISION}{}", &text[..head], &text[tail..])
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

#[cfg(test)]
mod tests {
    use super::{HEAD, TAIL, failure_line};

    #[test]
    fn a_link_failure_keeps_the_undefined_symbol_on_one_line() {
        assert_a_link_failure_keeps_the_undefined_symbol_on_one_line();
    }

    fn assert_a_link_failure_keeps_the_undefined_symbol_on_one_line() {
        let command = "-lc ".repeat(HEAD + TAIL);
        let stderr = format!(
            r#"{{"message":"linking with `cc` failed","level":"error","rendered":"\u001b[1m\u001b[91merror\u001b[0m: linking with `cc` failed\n  = note: \"cc\" {command}\n  = note: rust-lld: error: undefined symbol: crab_missing\n          >>> referenced by main.o\n\n"}}"#
        );
        let detail = failure_line(stderr.as_bytes()).unwrap();
        assert!(detail.starts_with(r#"error: linking with `cc` failed\n  = note: "cc" -lc"#));
        assert!(detail.contains(r"undefined symbol: crab_missing\n"));
        assert!(detail.contains("..."));
        assert!(!detail.contains(['\n', '\u{1b}']));
        assert!(detail.len() <= HEAD + TAIL);
    }

    #[test]
    fn a_diagnostic_without_rendered_text_keeps_its_message() {
        assert_a_diagnostic_without_rendered_text_keeps_its_message();
    }

    fn assert_a_diagnostic_without_rendered_text_keeps_its_message() {
        let stderr = br#"{"message":"mismatched types","level":"error","rendered":null}"#;
        assert_eq!(failure_line(stderr).as_deref(), Some("mismatched types"));
    }
}
