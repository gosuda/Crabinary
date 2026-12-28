//! Adapter for pinned Rust 1.101.0 CLI queries, `rustdoc` flags, unit argument decoding, stderr JSON messages, and output discovery (D3, D51, D53).

mod cli;
mod unit_args;

use std::collections::BTreeSet;
use std::ffi::OsString;
use std::fs;
use std::path::{Path, PathBuf};

use receipt::capability::{LtoRequested, lto_requested};
use serde::Deserialize;

pub(crate) use cli::{is_query_invocation, is_rustdoc_invocation, rewrite_rustdoc_args};
pub(crate) use unit_args::{
    needs_codegen, preclassified_emit_kind, step_codegen_arg, takes_separate_value, target_triple,
    unit_debuginfo,
};

/// Version-independent unit facts decoded from compiler arguments, stderr messages, and dep-info outputs.
pub(crate) struct CompilerUnitFacts {
    /// Resolved existing output files produced by the unit.
    pub(crate) output_paths: Vec<PathBuf>,
    /// Resolved non-secret source input files referenced by the unit.
    pub(crate) source_paths: Vec<PathBuf>,
    /// Requested LTO mode when the finalized `--emit` set requires code generation (D22).
    pub(crate) requested_lto: Option<LtoRequested>,
    /// Whether effective debuginfo asks for more than line tables (D19).
    pub(crate) asks_more_than_line_tables: bool,
    /// Configured linker name (`-C linker=...` or `-fuse-ld=...`), or `"default"` (D26).
    pub(crate) selected_linker: String,
    /// Crate name from `--crate-name`, if present.
    pub(crate) crate_name: Option<String>,
}

#[derive(Deserialize)]
struct WireCompilerArtifactLine {
    #[serde(rename = "$message_type")]
    message_type: Option<String>,
    artifact: Option<String>,
}

/// Decodes compiler CLI flags, stderr messages, and compiler-generated output and dep-info source paths.
#[must_use]
pub(crate) fn collect_unit_facts(
    args: &[OsString],
    cwd: &Path,
    expected_outputs: &[PathBuf],
    captured_stderr: &[u8],
) -> CompilerUnitFacts {
    let output_paths = discover_unit_outputs(args, cwd, expected_outputs, captured_stderr);
    let source_paths = discover_source_paths(args, cwd, &output_paths);
    let effective_debuginfo = unit_args::unit_debuginfo(args);
    CompilerUnitFacts {
        output_paths,
        source_paths,
        requested_lto: compute_requested_lto(args),
        asks_more_than_line_tables: unit_args::asks_more_than_line_tables(&effective_debuginfo),
        selected_linker: unit_args::selected_linker(args),
        crate_name: unit_args::crate_name(args),
    }
}

fn compute_requested_lto(args: &[OsString]) -> Option<LtoRequested> {
    if !needs_codegen(args) {
        return None;
    }
    let string_args: Vec<String> = args
        .iter()
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    Some(lto_requested(&string_args))
}

fn discover_unit_outputs(
    args: &[OsString],
    cwd: &Path,
    expected_outputs: &[PathBuf],
    captured_stderr: &[u8],
) -> Vec<PathBuf> {
    let mut set = BTreeSet::new();
    for path in expected_outputs {
        record_existing_file(cwd, path, &mut set);
    }
    for path in decode_stderr_artifacts(captured_stderr) {
        record_existing_file(cwd, &path, &mut set);
    }
    for path in unit_args::explicit_output_paths(args) {
        record_existing_file(cwd, &path, &mut set);
    }
    set.into_iter().collect()
}

fn record_existing_file(cwd: &Path, candidate: &Path, set: &mut BTreeSet<PathBuf>) {
    let resolved = resolve_against(cwd, candidate);
    if resolved.is_file() {
        set.insert(resolved);
    }
}

fn resolve_against(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn decode_stderr_artifacts(captured_stderr: &[u8]) -> Vec<PathBuf> {
    captured_stderr
        .split(|byte| *byte == b'\n')
        .filter_map(stderr_artifact)
        .collect()
}

pub(crate) fn stderr_artifact(line: &[u8]) -> Option<PathBuf> {
    if !line.starts_with(b"{") {
        return None;
    }
    let parsed = sonic_rs::from_slice::<WireCompilerArtifactLine>(line).ok()?;
    if parsed.message_type.as_deref() != Some("artifact") {
        return None;
    }
    parsed.artifact.map(PathBuf::from)
}

fn discover_source_paths(args: &[OsString], cwd: &Path, outputs: &[PathBuf]) -> Vec<PathBuf> {
    let mut candidates: BTreeSet<PathBuf> = outputs
        .iter()
        .filter(|path| path.extension().is_some_and(|ext| ext == "d"))
        .filter_map(|dep_file| fs::read_to_string(dep_file).ok())
        .flat_map(|text| parse_dep_info_sources(&text))
        .map(|dep| resolve_against(cwd, Path::new(&dep)))
        .collect();
    if candidates.is_empty()
        && let Some(primary) = unit_args::primary_source_arg(args)
    {
        candidates.insert(resolve_against(cwd, &primary));
    }
    candidates
        .into_iter()
        .filter(|path| !is_secret_path(path))
        .collect()
}

fn parse_dep_info_sources(text: &str) -> Vec<String> {
    let Some(first_rule) = text
        .lines()
        .find(|line| !line.trim().is_empty() && line.contains(": "))
    else {
        return Vec::new();
    };
    let Some((_, deps)) = first_rule.split_once(": ") else {
        return Vec::new();
    };
    split_makefile_words(deps)
}

fn split_makefile_words(deps: &str) -> Vec<String> {
    let mut words = Vec::new();
    let mut current = String::new();
    let mut chars = deps.chars().peekable();
    while let Some(ch) = chars.next() {
        if ch == '\\' && chars.peek() == Some(&' ') {
            current.push(' ');
            let _ = chars.next();
        } else if ch.is_whitespace() {
            flush_word(&mut words, &mut current);
        } else {
            current.push(ch);
        }
    }
    flush_word(&mut words, &mut current);
    words
}

fn flush_word(words: &mut Vec<String>, current: &mut String) {
    if !current.is_empty() {
        words.push(std::mem::take(current));
    }
}

pub(crate) fn is_secret_path(path: &Path) -> bool {
    if protected_name(path)
        || path
            .canonicalize()
            .is_ok_and(|target| protected_name(&target))
    {
        return true;
    }
    let mut current = path.to_path_buf();
    for _ in 0..8 {
        let Ok(target) = std::fs::read_link(&current) else {
            return false;
        };
        current = current.parent().unwrap_or(Path::new("")).join(target);
        if protected_name(&current) {
            return true;
        }
    }
    true
}

fn protected_name(path: &Path) -> bool {
    path.components().any(|part| part.as_os_str() == ".git")
        || path
            .file_name()
            .and_then(std::ffi::OsStr::to_str)
            .is_some_and(secret_name)
}

fn secret_name(name: &str) -> bool {
    if name.starts_with(".env")
        || matches!(
            name,
            ".aws"
                | ".credentials"
                | ".dockercfg"
                | ".git-credentials"
                | ".gnupg"
                | ".htpasswd"
                | ".netrc"
                | "_netrc"
                | ".npmrc"
                | ".passwd"
                | ".pypirc"
                | ".ssh"
                | "access_token"
                | "auth.json"
                | "client_secret.json"
                | "credentials"
                | "credentials.json"
                | "credentials.toml"
                | "id_dsa"
                | "id_ecdsa"
                | "id_ed25519"
                | "id_ed448"
                | "id_elliptic_curve"
                | "id_rsa"
                | "keystore"
                | "krb5.keytab"
                | "passwd"
                | "password"
                | "passwords"
                | "secret"
                | "secret.json"
                | "secret.key"
                | "secret.toml"
                | "secret.txt"
                | "secret.yaml"
                | "secret.yml"
                | "secrets"
                | "secrets.json"
                | "secrets.toml"
                | "secrets.txt"
                | "secrets.yaml"
                | "secrets.yml"
                | "service-account.json"
                | "service_account.json"
                | "serviceaccount.json"
                | "shadow"
                | "token"
                | "token.json"
        )
    {
        return true;
    }
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        ["jks", "kdbx", "key", "keystore", "p12", "pem", "pfx", "ppk"]
            .iter()
            .any(|suffix| extension.eq_ignore_ascii_case(suffix))
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::decode_stderr_artifacts;

    fn check_decode_stderr_artifacts_extracts_only_artifact_notifications() {
        let stream = br#"{"$message_type":"diagnostic","message":"ok"}
{"$message_type":"artifact","artifact":"/ws/target/debug/demo","emit":"link"}
plain warning line
"#;
        let decoded = decode_stderr_artifacts(stream);
        assert_eq!(decoded, vec![PathBuf::from("/ws/target/debug/demo")]);
    }

    #[test]
    fn decode_stderr_artifacts_extracts_only_artifact_notifications() {
        check_decode_stderr_artifacts_extracts_only_artifact_notifications();
    }
}
