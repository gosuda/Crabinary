//! Adapter for pinned Cargo 1.101.0 wire messages, metadata queries, and unit profile argv layout (D21, D51, D53).

mod unit_profile;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::cargo::REMOVED_VARIABLES;

pub(crate) use unit_profile::extract_unit_profile;

/// Version-independent unit artifact facts normalized from a pinned Cargo build message.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct ReportedArtifact {
    /// Normalized `<name>@<version>` package identifier, when valid.
    pub(crate) package: Option<String>,
    /// Raw manifest path reported by Cargo.
    pub(crate) manifest_path: String,
    /// Parent directory of `manifest_path`.
    pub(crate) manifest_dir: Option<PathBuf>,
    /// Normalized crate target name (`-` mapped to `_`).
    pub(crate) target_name: String,
    /// Normalized profile optimization level (`"0"`, `"1"`, `"2"`, `"3"`, `"s"`, `"z"`).
    pub(crate) opt_level: String,
    /// Normalized profile debuginfo setting (`"0"`, `"1"`, `"2"`, `"line-tables-only"`, ...).
    pub(crate) debuginfo: String,
    /// Whether Cargo compiled this unit in test or benchmark mode (`profile.test`).
    pub(crate) test: bool,
    /// Output file paths reported for this unit.
    pub(crate) filenames: Vec<String>,
}

/// Classification of one line from pinned Cargo's standard output stream.
pub(crate) enum DecodedCargoLine {
    /// Normalized `compiler-artifact` facts.
    Artifact(Box<ReportedArtifact>),
    /// Terminal `build-finished` marker before runtime output begins.
    BuildFinished,
    /// Another Cargo JSON message (`compiler-message`, `build-script-executed`, ...).
    OtherJson,
    /// Non-JSON text output.
    PlainText,
}

#[derive(Deserialize)]
struct WireReasonProbe {
    reason: Option<String>,
}

#[derive(Deserialize)]
struct WireArtifactMessage {
    package_id: String,
    manifest_path: String,
    target: WireTarget,
    profile: WireArtifactProfile,
    filenames: Vec<String>,
}

#[derive(Deserialize)]
struct WireTarget {
    name: String,
}

#[derive(Deserialize)]
struct WireArtifactProfile {
    opt_level: String,
    debuginfo: WireDebugInfo,
    test: bool,
}

#[derive(Deserialize)]
#[serde(untagged)]
enum WireDebugInfo {
    Int(u64),
    Text(String),
}

impl WireDebugInfo {
    fn into_normalized(self) -> String {
        match self {
            WireDebugInfo::Int(val) => val.to_string(),
            WireDebugInfo::Text(text) => text,
        }
    }
}

#[derive(Deserialize)]
struct WireMetadataPaths {
    workspace_root: String,
    target_directory: String,
}

/// Synthesizes pinned Cargo 1.101.0's `--message-format` flag and reports whether the caller asked for JSON stdout.
#[must_use]
pub(crate) fn effective_message_format(user_format: Option<&str>) -> (String, bool) {
    match user_format {
        None | Some("human") => (
            String::from("--message-format=json-render-diagnostics"),
            false,
        ),
        Some("short") => (
            String::from("--message-format=json-diagnostic-short,json-render-diagnostics"),
            false,
        ),
        Some(other) if other.split(',').any(|part| part.starts_with("json")) => {
            (format!("--message-format={other}"), true)
        }
        Some(other) => (
            format!("--message-format=json-render-diagnostics,{other}"),
            false,
        ),
    }
}

/// Decodes one line of pinned Cargo 1.101.0 stdout into version-independent coordinator facts.
#[must_use]
pub(crate) fn decode_stdout_line(line: &[u8]) -> DecodedCargoLine {
    let trimmed = trim_ascii_whitespace(line);
    if !trimmed.starts_with(b"{") {
        return DecodedCargoLine::PlainText;
    }
    let Ok(probe) = sonic_rs::from_slice::<WireReasonProbe>(trimmed) else {
        return DecodedCargoLine::PlainText;
    };
    let Some(reason) = probe.reason else {
        return DecodedCargoLine::PlainText;
    };
    if reason == "build-finished" {
        return DecodedCargoLine::BuildFinished;
    }
    if reason == "compiler-artifact"
        && let Ok(wire) = sonic_rs::from_slice::<WireArtifactMessage>(trimmed)
    {
        return DecodedCargoLine::Artifact(Box::new(normalize_artifact(wire)));
    }
    DecodedCargoLine::OtherJson
}

fn normalize_artifact(wire: WireArtifactMessage) -> ReportedArtifact {
    let manifest_dir = Path::new(&wire.manifest_path)
        .parent()
        .map(Path::to_path_buf);
    ReportedArtifact {
        package: parse_package_id_pair(&wire.package_id),
        manifest_path: wire.manifest_path,
        manifest_dir,
        target_name: wire.target.name.replace('-', "_"),
        opt_level: wire.profile.opt_level,
        debuginfo: wire.profile.debuginfo.into_normalized(),
        test: wire.profile.test,
        filenames: wire.filenames,
    }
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

fn parse_package_id_pair(package_id: &str) -> Option<String> {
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

/// Whether one pinned Cargo 1.101.0 clustered short-option token enables release mode.
///
/// Value-taking short options consume the rest of their cluster, so any later `r` is a value byte.
#[must_use]
pub(crate) fn short_cluster_requests_release(text: &str) -> bool {
    let Some(cluster) = text.strip_prefix('-') else {
        return false;
    };
    if cluster.is_empty() || cluster.starts_with('-') {
        return false;
    }
    for byte in cluster.bytes() {
        match byte {
            b'r' => return true,
            b'F' | b'Z' | b'j' | b'm' | b'p' => return false,
            _ => {}
        }
    }
    false
}

/// Queries pinned Cargo 1.101.0 `metadata --format-version 1 --no-deps --offline` for workspace and target directories.
#[must_use]
pub(crate) fn query_workspace_and_target_dir(
    before_dash: &[OsString],
    cwd: &Path,
) -> Option<(PathBuf, PathBuf)> {
    let mut cmd = Command::new(pinned_cargo_executable());
    cmd.current_dir(cwd)
        .args([
            "metadata",
            "--format-version",
            "1",
            "--no-deps",
            "--offline",
        ])
        .args(forwarded_metadata_args(before_dash))
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null());
    for name in REMOVED_VARIABLES {
        cmd.env_remove(name);
    }
    let pinned_compiler =
        platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustc");
    if pinned_compiler.is_file() {
        cmd.env("RUSTC", pinned_compiler);
    }
    let output = cmd.output().ok()?;
    if !output.status.success() {
        return None;
    }
    let parsed: WireMetadataPaths = sonic_rs::from_slice(&output.stdout).ok()?;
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

#[cfg(test)]
mod tests {
    use super::{DecodedCargoLine, decode_stdout_line, short_cluster_requests_release};

    fn check_decode_normalizes_int_and_named_debuginfo_and_targets() {
        let line = br#"{"reason":"compiler-artifact","package_id":"path+file:///ws/my-pkg#0.2.0","manifest_path":"/ws/my-pkg/Cargo.toml","target":{"name":"my-target"},"profile":{"opt_level":"1","debuginfo":"line-tables-only","test":true},"filenames":["/ws/target/debug/my-target"],"fresh":false}"#;
        let DecodedCargoLine::Artifact(art) = decode_stdout_line(line) else {
            panic!("expected artifact line");
        };
        assert_eq!(art.package.as_deref(), Some("my-pkg@0.2.0"));
        assert_eq!(art.target_name, "my_target");
        assert_eq!(art.opt_level, "1");
        assert_eq!(art.debuginfo, "line-tables-only");
        assert!(art.test);
    }

    #[test]
    fn decode_normalizes_int_and_named_debuginfo_and_targets() {
        check_decode_normalizes_int_and_named_debuginfo_and_targets();
    }

    fn check_clustered_short_release_is_recognized() {
        assert!(short_cluster_requests_release("-r"));
        assert!(short_cluster_requests_release("-qr"));
        assert!(short_cluster_requests_release("-rq"));
    }

    #[test]
    fn clustered_short_release_is_recognized() {
        check_clustered_short_release_is_recognized();
    }

    fn check_short_option_values_do_not_enable_release() {
        assert!(!short_cluster_requests_release("--release"));
        assert!(!short_cluster_requests_release("-mrelease"));
        assert!(!short_cluster_requests_release("-qZmirrored"));
        assert!(!short_cluster_requests_release("-q"));
    }

    #[test]
    fn short_option_values_do_not_enable_release() {
        check_short_option_values_do_not_enable_release();
    }
}
