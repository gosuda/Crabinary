//! Pinned Cargo 1.101.0 command-line option and clustered short-flag decoding (D21, D51, D53).

use std::ffi::OsString;
use std::path::PathBuf;

/// Whether a Cargo command only builds/checks artifacts or also executes compiled runtime code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionKind {
    /// Builds or checks artifacts without executing user code (`build`, `check`, `--no-run`).
    BuildOnly,
    /// Executes compiled runtime code (`run`, or `test`/`bench` without `--no-run`).
    RunsCode,
}

struct ParsedCargoFlags {
    release: bool,
    help_or_version: bool,
    explicit_profile: Option<String>,
}

/// Resolves the effective Cargo profile name for `command` and `before_dash` arguments.
#[must_use]
pub(crate) fn selected_profile(command: &str, before_dash: &[OsString]) -> String {
    let flags = scan_cargo_flags(before_dash);
    if let Some(profile) = flags.explicit_profile {
        return profile;
    }
    default_profile(command, flags.release)
}

/// Whether `before_dash` asks Cargo for `--help` / `-h` or `--version` / `-V` (including clustered short options).
#[must_use]
pub(crate) fn has_help_or_version(before_dash: &[OsString]) -> bool {
    scan_cargo_flags(before_dash).help_or_version
}

/// Whether `command` executes compiled runtime code for these Cargo arguments.
#[must_use]
pub(crate) fn execution_kind(command: &str, before_dash: &[OsString]) -> ExecutionKind {
    match command {
        "run" => ExecutionKind::RunsCode,
        "test" | "bench" if !has_no_run_flag(before_dash) => ExecutionKind::RunsCode,
        _ => ExecutionKind::BuildOnly,
    }
}

fn has_no_run_flag(before_dash: &[OsString]) -> bool {
    let mut idx = 0;
    while idx < before_dash.len() {
        if before_dash[idx].to_str() == Some("--") {
            return false;
        }
        if before_dash[idx].to_str() == Some("--no-run") {
            return true;
        }
        idx += cargo_option_step(before_dash, idx);
    }
    false
}

/// Number of argv entries Cargo consumes for the option at `idx`.
pub(crate) fn cargo_option_step(before_dash: &[OsString], idx: usize) -> usize {
    let mut parsed = ParsedCargoFlags {
        release: false,
        help_or_version: false,
        explicit_profile: None,
    };
    consume_flag_token(before_dash, idx, &mut parsed)
}

/// Matches a manifest option (`--manifest-path`, `--manifest-path=`, `-m`, `-m=`, `-qm`, ...) at `idx`.
pub(super) fn manifest_arg_at(before_dash: &[OsString], idx: usize) -> Option<(usize, PathBuf)> {
    let text = before_dash.get(idx)?.to_str()?;
    if text == "--manifest-path" {
        let path = before_dash.get(idx + 1).map(PathBuf::from)?;
        return Some((2, path));
    }
    if let Some(rest) = text.strip_prefix("--manifest-path=") {
        return Some((1, PathBuf::from(rest)));
    }
    let (step, matched) = match_short_path(before_dash, idx, text, Some('m'))?;
    Some((step, matched?))
}

/// Extracts the last path argument supplied via `long`, `prefix`, or optional `short` flag.
#[must_use]
pub(crate) fn explicit_flag_path(
    before_dash: &[OsString],
    long: &str,
    prefix: &str,
    short: Option<char>,
) -> Option<PathBuf> {
    let mut found = None;
    let mut idx = 0;
    while idx < before_dash.len() {
        let Some(text) = before_dash[idx].to_str() else {
            idx += 1;
            continue;
        };
        if text == long {
            found = before_dash.get(idx + 1).map(PathBuf::from).or(found);
            idx += 2;
            continue;
        }
        if let Some(rest) = text.strip_prefix(prefix) {
            found = Some(PathBuf::from(rest));
            idx += 1;
            continue;
        }
        if let Some((step, matched)) = match_short_path(before_dash, idx, text, short) {
            found = matched.or(found);
            idx += step;
            continue;
        }
        idx += step_unmatched_option(before_dash, idx, text);
    }
    found
}

fn match_short_path(
    before_dash: &[OsString],
    idx: usize,
    text: &str,
    target_short: Option<char>,
) -> Option<(usize, Option<PathBuf>)> {
    let wanted = target_short?;
    let cluster = short_cluster(text)?;
    for (pos, ch) in cluster.char_indices() {
        if let Some(step) = short_option_step(before_dash, idx, cluster, pos, ch, wanted) {
            return Some(step);
        }
    }
    None
}

fn short_option_step(
    before_dash: &[OsString],
    idx: usize,
    cluster: &str,
    pos: usize,
    ch: char,
    wanted: char,
) -> Option<(usize, Option<PathBuf>)> {
    let tail = &cluster[pos + ch.len_utf8()..];
    if ch == wanted {
        return Some(short_target_step(before_dash, idx, tail));
    }
    if is_short_value_option(ch) {
        return Some((value_option_step(tail), None));
    }
    None
}

fn short_target_step(before_dash: &[OsString], idx: usize, tail: &str) -> (usize, Option<PathBuf>) {
    if tail.is_empty() {
        return (2, before_dash.get(idx + 1).map(PathBuf::from));
    }
    (
        1,
        Some(PathBuf::from(tail.strip_prefix('=').unwrap_or(tail))),
    )
}

fn value_option_step(tail: &str) -> usize {
    if tail.is_empty() { 2 } else { 1 }
}

fn default_profile(command: &str, release: bool) -> String {
    if command == "bench" {
        return String::from("bench");
    }
    if release {
        return String::from("release");
    }
    if command == "test" {
        return String::from("test");
    }
    String::from("dev")
}

fn scan_cargo_flags(before_dash: &[OsString]) -> ParsedCargoFlags {
    let mut parsed = ParsedCargoFlags {
        release: false,
        help_or_version: false,
        explicit_profile: None,
    };
    let mut idx = 0;
    while idx < before_dash.len() {
        idx += consume_flag_token(before_dash, idx, &mut parsed);
    }
    parsed
}

fn consume_flag_token(
    before_dash: &[OsString],
    idx: usize,
    parsed: &mut ParsedCargoFlags,
) -> usize {
    let Some(text) = before_dash[idx].to_str() else {
        return 1;
    };
    if text == "--release" {
        parsed.release = true;
        return 1;
    }
    if matches!(text, "--help" | "--version") {
        parsed.help_or_version = true;
        return 1;
    }
    if text == "--profile" {
        if let Some(val) = before_dash.get(idx + 1) {
            parsed.explicit_profile = Some(val.to_string_lossy().into_owned());
            return 2;
        }
        return 1;
    }
    if let Some(val) = text.strip_prefix("--profile=") {
        parsed.explicit_profile = Some(val.to_owned());
        return 1;
    }
    if let Some(cluster) = short_cluster(text) {
        return consume_short_cluster(before_dash, idx, cluster, parsed);
    }
    step_unmatched_option(before_dash, idx, text)
}

fn consume_short_cluster(
    before_dash: &[OsString],
    idx: usize,
    cluster: &str,
    parsed: &mut ParsedCargoFlags,
) -> usize {
    for (pos, ch) in cluster.char_indices() {
        match ch {
            'r' => parsed.release = true,
            'h' | 'V' => parsed.help_or_version = true,
            'q' | 'v' => {}
            other if is_short_value_option(other) => {
                let tail = &cluster[pos + ch.len_utf8()..];
                return step_after_short_value(before_dash, idx, other, tail);
            }
            _ => break,
        }
    }
    1
}

fn step_after_short_value(before_dash: &[OsString], idx: usize, ch: char, tail: &str) -> usize {
    if !tail.is_empty() {
        return 1;
    }
    if ch == 'p' {
        let next_is_flag = before_dash
            .get(idx + 1)
            .and_then(|val| val.to_str())
            .is_some_and(|next| next.starts_with('-'));
        return if next_is_flag { 1 } else { 2 };
    }
    2
}

fn step_unmatched_option(before_dash: &[OsString], idx: usize, text: &str) -> usize {
    if is_mandatory_long_value_option(text) {
        return 2;
    }
    if is_optional_long_value_option(text) {
        let next_is_flag = before_dash
            .get(idx + 1)
            .and_then(|val| val.to_str())
            .is_some_and(|next| next.starts_with('-'));
        return if next_is_flag { 1 } else { 2 };
    }
    1
}

fn short_cluster(text: &str) -> Option<&str> {
    if text.starts_with('-') && !text.starts_with("--") && text.len() > 1 {
        Some(&text[1..])
    } else {
        None
    }
}

fn is_short_value_option(ch: char) -> bool {
    matches!(ch, 'p' | 'F' | 'j' | 'Z' | 'm')
}

fn is_mandatory_long_value_option(text: &str) -> bool {
    matches!(
        text,
        "--target-dir"
            | "--manifest-path"
            | "--message-format"
            | "--color"
            | "--config"
            | "--exclude"
            | "--features"
            | "--jobs"
            | "--artifact-dir"
    )
}

fn is_optional_long_value_option(text: &str) -> bool {
    matches!(
        text,
        "--package" | "--target" | "--bin" | "--example" | "--test" | "--bench"
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{ExecutionKind, execution_kind, has_help_or_version, selected_profile};

    fn os_words(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    fn check_clustered_short_release_and_value_flags() {
        assert_eq!(selected_profile("build", &os_words(&["-qr"])), "release");
        assert_eq!(selected_profile("build", &os_words(&["-vvr"])), "release");
        assert_eq!(selected_profile("test", &os_words(&["-rq"])), "release");
        assert_eq!(selected_profile("build", &os_words(&["-pr"])), "dev");
        assert_eq!(selected_profile("build", &os_words(&["-Fr"])), "dev");
        assert_eq!(
            selected_profile("build", &os_words(&["-p", "-r"])),
            "release"
        );
        assert_eq!(selected_profile("bench", &os_words(&["-qr"])), "bench");
        assert!(has_help_or_version(&os_words(&["-qh"])));
        assert_eq!(
            super::explicit_flag_path(
                &os_words(&["-m=nested/Cargo.toml"]),
                "--manifest-path",
                "--manifest-path=",
                Some('m'),
            ),
            Some(std::path::PathBuf::from("nested/Cargo.toml"))
        );
        assert_eq!(
            execution_kind("test", &os_words(&["--package", "pkg", "--no-run"])),
            ExecutionKind::BuildOnly
        );
        assert_eq!(
            execution_kind("test", &os_words(&["--no-run"])),
            ExecutionKind::BuildOnly
        );
    }

    #[test]
    fn clustered_short_release_and_value_flags() {
        check_clustered_short_release_and_value_flags();
    }
}
