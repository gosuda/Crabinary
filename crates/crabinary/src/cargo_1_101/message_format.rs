//! Pinned Cargo 1.101.0 `--message-format` option extraction and JSON stream synthesis (D21, D51).

use std::ffi::OsString;

use super::cli_flags::{cargo_option_step, has_help_or_version};

/// Pinned Cargo 1.101.0 child argv with normalized `--message-format` stream metadata.
pub(crate) struct NormalizedCargoInvocation {
    /// Arguments passed directly to pinned Cargo (starting with `command`).
    pub(crate) cargo_args: Vec<OsString>,
    /// Whether Cargo's stdout emits JSON build messages.
    pub(crate) json_stream: bool,
    /// Whether the caller explicitly requested JSON messages on stdout.
    pub(crate) user_wants_json_stdout: bool,
}

/// Normalizes a pinned Cargo 1.101.0 invocation from `--no-store`-stripped `before_dash` and `dash_tail` slices.
#[must_use]
pub(crate) fn normalize_cargo_invocation(
    command: &str,
    before_dash: &[OsString],
    cargo_option_end: usize,
    dash_tail: &[OsString],
) -> NormalizedCargoInvocation {
    let cargo_slice = &before_dash[..cargo_option_end];
    let program_tail = &before_dash[cargo_option_end..];
    if has_help_or_version(cargo_slice) {
        let mut out = Vec::with_capacity(before_dash.len() + dash_tail.len() + 1);
        out.push(OsString::from(command));
        out.extend_from_slice(before_dash);
        out.extend_from_slice(dash_tail);
        return NormalizedCargoInvocation {
            cargo_args: out,
            json_stream: false,
            user_wants_json_stdout: false,
        };
    }
    let (filtered_cargo, user_format) = strip_user_message_format(cargo_slice);
    let (format_flag, user_json) = effective_message_format(user_format.as_deref());
    let mut out =
        Vec::with_capacity(filtered_cargo.len() + program_tail.len() + dash_tail.len() + 2);
    out.push(OsString::from(command));
    out.push(OsString::from(format_flag));
    out.extend(filtered_cargo);
    out.extend_from_slice(program_tail);
    out.extend_from_slice(dash_tail);
    NormalizedCargoInvocation {
        cargo_args: out,
        json_stream: true,
        user_wants_json_stdout: user_json,
    }
}

fn strip_user_message_format(cargo_slice: &[OsString]) -> (Vec<OsString>, Option<String>) {
    let mut filtered = Vec::with_capacity(cargo_slice.len());
    let mut user_format = None;
    let mut idx = 0;
    while idx < cargo_slice.len() {
        if let Some((step, fmt)) = message_format_at(cargo_slice, idx) {
            user_format = Some(fmt);
            idx += step;
            continue;
        }
        let step = cargo_option_step(cargo_slice, idx)
            .min(cargo_slice.len() - idx)
            .max(1);
        filtered.extend_from_slice(&cargo_slice[idx..idx + step]);
        idx += step;
    }
    (filtered, user_format)
}

fn message_format_at(cargo_slice: &[OsString], idx: usize) -> Option<(usize, String)> {
    let text = cargo_slice.get(idx)?.to_str()?;
    if text == "--message-format" {
        let val = cargo_slice.get(idx + 1)?.to_str()?;
        return Some((2, val.to_owned()));
    }
    let val = text.strip_prefix("--message-format=")?;
    Some((1, val.to_owned()))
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

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::normalize_cargo_invocation;

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn check_separate_and_equals_message_format_normalization() {
        let sep_short = os_args(&["--message-format", "short", "--offline"]);
        let norm_sep = normalize_cargo_invocation("build", &sep_short, sep_short.len(), &[]);
        assert!(norm_sep.json_stream);
        assert!(!norm_sep.user_wants_json_stdout);
        assert_eq!(
            norm_sep.cargo_args,
            os_args(&[
                "build",
                "--message-format=json-diagnostic-short,json-render-diagnostics",
                "--offline",
            ])
        );

        let eq_short = os_args(&["--message-format=short", "--release"]);
        let norm_eq = normalize_cargo_invocation("check", &eq_short, eq_short.len(), &[]);
        assert!(norm_eq.json_stream);
        assert!(!norm_eq.user_wants_json_stdout);
        assert_eq!(
            norm_eq.cargo_args,
            os_args(&[
                "check",
                "--message-format=json-diagnostic-short,json-render-diagnostics",
                "--release",
            ])
        );

        let sep_json = os_args(&["--message-format", "json"]);
        let norm_json = normalize_cargo_invocation("build", &sep_json, sep_json.len(), &[]);
        assert!(norm_json.json_stream);
        assert!(norm_json.user_wants_json_stdout);
        assert_eq!(
            norm_json.cargo_args,
            os_args(&["build", "--message-format=json"])
        );
    }

    #[test]
    fn separate_and_equals_message_format_options_normalize_consistently() {
        check_separate_and_equals_message_format_normalization();
    }
}
