//! Pinned Cargo JSON build-phase parsing and live post-`build-finished` stdout streaming (D21, D51).

use std::io::{self, BufRead, Read, Write};

use serde::Deserialize;

/// One `compiler-artifact` message emitted by pinned Cargo (D21, D51).
#[derive(Clone, Debug, Deserialize)]
pub struct CargoArtifactMessage {
    /// Cargo `PackageIdSpec` URL with `#` version fragment.
    pub package_id: String,
    /// Path to the unit's `Cargo.toml`.
    pub manifest_path: String,
    /// Cargo target descriptor.
    pub target: CargoTarget,
    /// Effective artifact profile flags.
    pub profile: CargoArtifactProfile,
    /// Uplifted or `deps/` output file paths for this unit.
    pub filenames: Vec<String>,
    /// Whether Cargo reused an existing fresh unit without invoking `RUSTC`.
    #[serde(default)]
    pub fresh: bool,
}

/// Target descriptor inside a Cargo `compiler-artifact` message.
#[derive(Clone, Debug, Deserialize)]
pub struct CargoTarget {
    /// Cargo target name (hyphens may appear here while `--crate-name` uses `_`).
    pub name: String,
}

/// Artifact profile settings inside a Cargo `compiler-artifact` message.
#[derive(Clone, Debug, Deserialize)]
pub struct CargoArtifactProfile {
    /// Optimization level (`"0"`, `"1"`, `"2"`, `"3"`, `"s"`, `"z"`).
    pub opt_level: String,
    /// Debuginfo level (integer `0`/`1`/`2` or named string such as `"line-tables-only"`).
    pub debuginfo: CargoDebugInfo,
    /// Whether Cargo compiled this unit as a `--test` harness.
    pub test: bool,
}

/// Cargo's untagged `ArtifactProfile.debuginfo` JSON representation on 1.101.0.
#[derive(Clone, Debug, PartialEq, Eq, Deserialize)]
#[serde(untagged)]
pub enum CargoDebugInfo {
    /// Integer debuginfo level (`0`, `1`, `2`).
    Int(u64),
    /// Named line-table setting (`"line-tables-only"`, `"line-directives-only"`).
    Text(String),
}

impl CargoDebugInfo {
    /// Normalized string representation matching `UnitProfile.debuginfo`.
    #[must_use]
    pub fn normalized(&self) -> String {
        match self {
            CargoDebugInfo::Int(val) => val.to_string(),
            CargoDebugInfo::Text(text) => text.clone(),
        }
    }
}

#[derive(Deserialize)]
struct ReasonProbe {
    reason: Option<String>,
}

/// Collected Cargo JSON build-phase artifacts and pre-runtime stdout bytes.
pub struct CargoBuildPhase {
    /// `compiler-artifact` messages observed before `build-finished`.
    pub artifacts: Vec<CargoArtifactMessage>,
    /// Output bytes buffered during the JSON build phase before `build-finished`.
    pub buffered_stdout: Vec<u8>,
    /// Whether Cargo emitted `{"reason":"build-finished",...}` before EOF.
    pub saw_build_finished: bool,
}

/// Reads Cargo's JSON build messages up to `build-finished`, stopping immediately so runtime stdout streams live.
///
/// # Errors
///
/// Returns an I/O error if reading from the Cargo stdout pipe fails.
pub fn read_build_phase<R: BufRead>(
    reader: &mut R,
    json_stream: bool,
    user_wants_json_stdout: bool,
) -> io::Result<CargoBuildPhase> {
    let mut phase = CargoBuildPhase {
        artifacts: Vec::new(),
        buffered_stdout: Vec::new(),
        saw_build_finished: false,
    };
    if !json_stream {
        return Ok(phase);
    }
    let mut line = Vec::new();
    while reader.read_until(b'\n', &mut line)? > 0 {
        let finished = consume_json_line(&line, user_wants_json_stdout, &mut phase);
        line.clear();
        if finished {
            phase.saw_build_finished = true;
            break;
        }
    }
    Ok(phase)
}

/// Streams remaining runtime `stdout` chunks live, flushing after every read so prompts appear immediately.
///
/// # Errors
///
/// Returns an I/O error if reading from `reader` or writing/flushing `out` fails.
pub fn stream_remaining_stdout<R: Read, W: Write>(reader: &mut R, out: &mut W) -> io::Result<()> {
    let mut chunk = [0_u8; 4096];
    loop {
        let count = reader.read(&mut chunk)?;
        if count == 0 {
            return Ok(());
        }
        out.write_all(&chunk[..count])?;
        out.flush()?;
    }
}

fn consume_json_line(line: &[u8], keep_json: bool, phase: &mut CargoBuildPhase) -> bool {
    match classify_json_line(line) {
        LineKind::Artifact(artifact) => {
            let _ = artifact.fresh;
            phase.artifacts.push(*artifact);
            if keep_json {
                phase.buffered_stdout.extend_from_slice(line);
            }
            false
        }
        LineKind::BuildFinished => {
            if keep_json {
                phase.buffered_stdout.extend_from_slice(line);
            }
            true
        }
        LineKind::OtherJson => {
            if keep_json {
                phase.buffered_stdout.extend_from_slice(line);
            }
            false
        }
        LineKind::PlainText => {
            phase.buffered_stdout.extend_from_slice(line);
            false
        }
    }
}

enum LineKind {
    Artifact(Box<CargoArtifactMessage>),
    BuildFinished,
    OtherJson,
    PlainText,
}

fn classify_json_line(line: &[u8]) -> LineKind {
    let trimmed = trim_ascii_whitespace(line);
    if !trimmed.starts_with(b"{") {
        return LineKind::PlainText;
    }
    let Ok(probe) = sonic_rs::from_slice::<ReasonProbe>(trimmed) else {
        return LineKind::PlainText;
    };
    let Some(reason) = probe.reason else {
        return LineKind::PlainText;
    };
    if reason == "build-finished" {
        return LineKind::BuildFinished;
    }
    if reason == "compiler-artifact"
        && let Ok(artifact) = sonic_rs::from_slice::<CargoArtifactMessage>(trimmed)
    {
        return LineKind::Artifact(Box::new(artifact));
    }
    LineKind::OtherJson
}

fn trim_ascii_whitespace(bytes: &[u8]) -> &[u8] {
    let start = bytes
        .iter()
        .position(|b| !b.is_ascii_whitespace())
        .unwrap_or(bytes.len());
    let end = bytes
        .iter()
        .rposition(|b| !b.is_ascii_whitespace())
        .map_or(start, |idx| idx + 1);
    &bytes[start..end]
}

/// Parses `<name>@<version>` from Cargo's `package_id` URL fragment per D51.
#[must_use]
pub fn parse_package_id_pair(package_id: &str) -> Option<String> {
    let (before_fragment, fragment) = package_id.split_once('#')?;
    if fragment.is_empty() {
        return None;
    }
    let (name, version) = split_fragment_or_url(before_fragment, fragment);
    if name.is_empty() || version.is_empty() {
        return None;
    }
    Some(format!("{name}@{version}"))
}

fn split_fragment_or_url<'a>(before_fragment: &'a str, fragment: &'a str) -> (&'a str, &'a str) {
    if let Some(pair) = fragment.split_once('@') {
        return pair;
    }
    let without_query = before_fragment
        .split_once('?')
        .map_or(before_fragment, |(path, _)| path)
        .trim_end_matches('/');
    let last_segment = without_query
        .rsplit_once('/')
        .map_or(without_query, |(_, seg)| seg);
    (last_segment, fragment)
}

#[cfg(test)]
mod tests {
    use std::io::{BufReader, Cursor};

    use super::{read_build_phase, stream_remaining_stdout};

    fn check_build_phase_stops_at_build_finished_leaving_runtime_prompt_unconsumed() {
        let input = b"{\"reason\":\"build-finished\",\"success\":true}\nprompt> ";
        let mut reader = BufReader::new(Cursor::new(&input[..]));
        let phase = read_build_phase(&mut reader, true, false).unwrap();
        assert!(phase.saw_build_finished);
        assert_eq!(phase.buffered_stdout, b"");
        let mut live_out = Vec::new();
        stream_remaining_stdout(&mut reader, &mut live_out).unwrap();
        assert_eq!(live_out, b"prompt> ");
    }

    #[test]
    fn build_phase_stops_at_build_finished_leaving_runtime_prompt_unconsumed() {
        check_build_phase_stops_at_build_finished_leaving_runtime_prompt_unconsumed();
    }
}
