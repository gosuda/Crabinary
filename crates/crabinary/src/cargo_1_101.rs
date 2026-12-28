//! Adapter for pinned Cargo 1.101.0 wire messages, CLI options, metadata queries, and unit profile argv layout (D21, D51, D53).

mod cli_flags;
mod config;
mod invocation;
mod layout;
mod run_scan;
mod unit_profile;

use std::ffi::OsString;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use serde::Deserialize;

use crate::policy::REMOVED_VARIABLES;

pub(crate) use cli_flags::{
    ExecutionKind, cargo_option_step, execution_kind, explicit_flag_path, has_help_or_version,
    selected_profile,
};
#[cfg(test)]
pub(crate) use config::configured_runner_for_target;
pub(crate) use config::{
    CaptureRunnerRequest, ResolvedRunner, SynthesizedCaptureArgs, configured_rustdoc,
    configured_target_dir, configured_targets, synthesize_capture_runner_args,
};
pub(crate) use invocation::{CargoInvocationError, normalize_cargo_invocation, split_command_args};
pub(crate) use layout::{
    classify_profile_executable_layout, is_compiler_intermediate_artifact,
    is_profile_build_cache_dir, remap_profile_library_subpath,
};
pub(crate) use run_scan::{cargo_option_scan_len, run_cargo_option_len, run_double_dash_position};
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
    /// Terminal `build-finished` marker before runtime output begins, with Cargo's success bit.
    BuildFinished(bool),
    /// Another Cargo JSON message (`compiler-message`, `build-script-executed`, ...).
    OtherJson,
    /// Invalid Cargo protocol or missing required artifact data.
    Invalid,
}

#[derive(Deserialize)]
struct WireReasonProbe {
    reason: String,
    success: Option<bool>,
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
    kind: Vec<String>,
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
    build_directory: String,
}

#[derive(Clone, Copy, PartialEq, Eq)]
pub(crate) enum MessageFormat {
    Human,
    Short,
    Json,
}

/// Maps one pinned Cargo message-format token to its output family.
#[must_use]
pub(crate) fn effective_message_format(token: &str) -> Option<MessageFormat> {
    match token {
        "human" => Some(MessageFormat::Human),
        "short" => Some(MessageFormat::Short),
        "json"
        | "json-diagnostic-short"
        | "json-diagnostic-rendered-ansi"
        | "json-render-diagnostics" => Some(MessageFormat::Json),
        _ => None,
    }
}

/// Clears inherited private role state and disables compiler wrappers for both metadata and builds.
pub(crate) fn prepare_cargo_environment(cmd: &mut Command) {
    for name in REMOVED_VARIABLES {
        cmd.env_remove(name);
    }
    cmd.env("RUSTC_WRAPPER", "")
        .env("RUSTC_WORKSPACE_WRAPPER", "")
        .env_remove("CARGO_BUILD_RUSTC_WRAPPER")
        .env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER");
}

/// Decodes one line of pinned Cargo 1.101.0 stdout into version-independent coordinator facts.
#[must_use]
pub(crate) fn decode_stdout_line(line: &[u8]) -> DecodedCargoLine {
    let trimmed = trim_ascii_whitespace(line);
    let Ok(probe) = sonic_rs::from_slice::<WireReasonProbe>(trimmed) else {
        return DecodedCargoLine::Invalid;
    };
    match probe.reason.as_str() {
        "build-finished" => probe
            .success
            .map_or(DecodedCargoLine::Invalid, DecodedCargoLine::BuildFinished),
        "compiler-artifact" => decode_artifact(trimmed),
        _ => DecodedCargoLine::OtherJson,
    }
}

fn decode_artifact(line: &[u8]) -> DecodedCargoLine {
    match sonic_rs::from_slice::<WireArtifactMessage>(line) {
        Ok(wire) if !wire.target.kind.is_empty() => {
            DecodedCargoLine::Artifact(Box::new(normalize_artifact(wire)))
        }
        _ => DecodedCargoLine::Invalid,
    }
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

/// Queries pinned Cargo 1.101.0 `metadata --format-version 1 --no-deps --offline` for workspace, target, and build directories.
#[must_use]
pub(crate) fn query_workspace_and_target_dir(
    before_dash: &[OsString],
    cwd: &Path,
    explicit_target: Option<&Path>,
) -> Option<(PathBuf, PathBuf, PathBuf)> {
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
    if let Some(target) = explicit_target {
        cmd.env("CARGO_TARGET_DIR", target);
    }
    prepare_cargo_environment(&mut cmd);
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
        PathBuf::from(parsed.build_directory),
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
        if let Some((step, manifest)) = cli_flags::manifest_arg_at(before_dash, idx) {
            out.push(OsString::from("--manifest-path"));
            out.push(manifest.into_os_string());
            idx += step;
            continue;
        }
        idx += forward_non_manifest_arg(before_dash, idx, &mut out);
    }
    out
}

fn forward_non_manifest_arg(
    before_dash: &[OsString],
    idx: usize,
    out: &mut Vec<OsString>,
) -> usize {
    let Some(text) = before_dash[idx].to_str() else {
        return 1;
    };
    if matches!(text, "--config" | "-Z") {
        return forward_separate_metadata_arg(before_dash, idx, out);
    }
    if text.starts_with("--config=") || inline_short_z_arg(text) {
        out.push(before_dash[idx].clone());
    }
    cli_flags::cargo_option_step(before_dash, idx)
}

fn forward_separate_metadata_arg(
    before_dash: &[OsString],
    idx: usize,
    out: &mut Vec<OsString>,
) -> usize {
    let Some(val) = before_dash.get(idx + 1) else {
        return 1;
    };
    out.push(before_dash[idx].clone());
    out.push(val.clone());
    2
}

fn inline_short_z_arg(text: &str) -> bool {
    text.starts_with("-Z") && !text.starts_with("--") && text.len() > 2
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{DecodedCargoLine, decode_stdout_line, forwarded_metadata_args};

    fn os_args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    fn check_decodes_build_finished_and_artifact_validation() {
        assert!(matches!(
            decode_stdout_line(br#"{"reason":"build-finished","success":true}"#),
            DecodedCargoLine::BuildFinished(true)
        ));
        assert!(matches!(
            decode_stdout_line(br#"{"reason":"build-finished","success":1}"#),
            DecodedCargoLine::Invalid
        ));
        assert!(matches!(
            decode_stdout_line(b"not json"),
            DecodedCargoLine::Invalid
        ));
        let line = br#"{"reason":"compiler-artifact","package_id":"path+file:///w#0.1.0","manifest_path":"/w/Cargo.toml","target":{"kind":["lib"],"name":"w"},"profile":{"opt_level":"0","debuginfo":2,"test":false},"filenames":["/w/libw.rlib"],"fresh":false}"#;
        let DecodedCargoLine::Artifact(artifact) = decode_stdout_line(line) else {
            panic!("artifact should decode");
        };
        assert_eq!(artifact.target_name, "w");
        assert_eq!(artifact.debuginfo, "2");
    }

    #[test]
    fn decodes_build_finished_and_artifact_validation() {
        check_decodes_build_finished_and_artifact_validation();
    }

    fn check_decode_normalizes_int_and_named_debuginfo_and_targets() {
        let line = br#"{"reason":"compiler-artifact","package_id":"path+file:///ws/my-pkg#0.2.0","manifest_path":"/ws/my-pkg/Cargo.toml","target":{"kind":["lib"],"name":"my-target"},"profile":{"opt_level":"1","debuginfo":"line-tables-only","test":true},"filenames":["/ws/target/debug/my-target"],"fresh":false}"#;
        let DecodedCargoLine::Artifact(art) = decode_stdout_line(line) else {
            panic!("expected artifact line");
        };
        assert_eq!(art.package.as_deref(), Some("my-pkg@0.2.0"));
        assert_eq!(art.target_name, "my_target");
        assert_eq!(art.opt_level, "1");
        assert_eq!(art.debuginfo, "line-tables-only");
        assert!(art.test);
        assert_eq!(
            forwarded_metadata_args(&os_args(&["-qm", "other/Cargo.toml", "--offline"])),
            os_args(&["--manifest-path", "other/Cargo.toml"])
        );
        assert_eq!(
            forwarded_metadata_args(&os_args(&["-qm=eq/Cargo.toml"])),
            os_args(&["--manifest-path", "eq/Cargo.toml"])
        );
    }

    #[test]
    fn decode_normalizes_int_and_named_debuginfo_and_targets() {
        check_decode_normalizes_int_and_named_debuginfo_and_targets();
    }
}
