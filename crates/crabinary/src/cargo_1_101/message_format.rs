//! Pinned Cargo 1.101.0 `--message-format` option decoding and output-mode synthesis (D21, D53).

use std::ffi::OsString;

use super::cli_flags::{cargo_option_step, has_help_or_version};
use super::run_scan::run_cargo_option_len;

/// Normalized Cargo child arguments and stdout stream mode produced by the Cargo 1.101.0 adapter.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct RewrittenCargoCommand {
    /// Complete argument vector passed to pinned Cargo (`[command, ...]`).
    pub(crate) cargo_args: Vec<OsString>,
    /// Whether pinned Cargo will emit JSON build messages on stdout.
    pub(crate) json_stream: bool,
    /// Whether the caller explicitly requested JSON messages on stdout.
    pub(crate) user_wants_json_stdout: bool,
}

/// Extracts `--message-format <FMT>` and `--message-format=<FMT>` within Cargo's option boundary
/// and injects the pinned Cargo 1.101.0 JSON message-format flag unless `--help` or `--version` is active.
#[must_use]
pub(crate) fn rewrite_command_args(
    command: &str,
    before_dash: &[OsString],
    dash_tail: &[OsString],
) -> RewrittenCargoCommand {
    let cargo_end = if command == "run" {
        run_cargo_option_len(before_dash)
    } else {
        before_dash.len()
    };
    if has_help_or_version(&before_dash[..cargo_end]) {
        let mut cargo_args = Vec::with_capacity(before_dash.len() + dash_tail.len() + 1);
        cargo_args.push(OsString::from(command));
        cargo_args.extend_from_slice(before_dash);
        cargo_args.extend_from_slice(dash_tail);
        return RewrittenCargoCommand {
            cargo_args,
            json_stream: false,
            user_wants_json_stdout: false,
        };
    }
    let (filtered, user_format) = extract_message_format(before_dash, cargo_end);
    let (format_flag, user_wants_json_stdout) = effective_message_format(user_format.as_deref());
    let mut cargo_args = Vec::with_capacity(filtered.len() + dash_tail.len() + 2);
    cargo_args.push(OsString::from(command));
    cargo_args.push(OsString::from(format_flag));
    cargo_args.extend(filtered);
    cargo_args.extend_from_slice(dash_tail);
    RewrittenCargoCommand {
        cargo_args,
        json_stream: true,
        user_wants_json_stdout,
    }
}

fn extract_message_format(
    before_dash: &[OsString],
    cargo_end: usize,
) -> (Vec<OsString>, Option<String>) {
    let mut filtered = Vec::with_capacity(before_dash.len());
    let mut user_format: Option<String> = None;
    let mut idx = 0;
    while idx < cargo_end {
        if let Some((step, fmt)) = message_format_at(before_dash, idx, cargo_end) {
            append_format(&mut user_format, fmt);
            idx += step;
            continue;
        }
        let step = cargo_option_step(&before_dash[..cargo_end], idx);
        let end = (idx + step).min(cargo_end);
        filtered.extend_from_slice(&before_dash[idx..end]);
        idx = end;
    }
    if cargo_end < before_dash.len() {
        filtered.extend_from_slice(&before_dash[cargo_end..]);
    }
    (filtered, user_format)
}

fn message_format_at(
    before_dash: &[OsString],
    idx: usize,
    cargo_end: usize,
) -> Option<(usize, &str)> {
    let text = before_dash.get(idx)?.to_str()?;
    if text == "--message-format" && idx + 1 < cargo_end {
        let val = before_dash.get(idx + 1)?.to_str()?;
        return Some((2, val));
    }
    text.strip_prefix("--message-format=").map(|val| (1, val))
}

fn append_format(slot: &mut Option<String>, next: &str) {
    match slot {
        Some(existing) if !existing.is_empty() && !next.is_empty() => {
            existing.push(',');
            existing.push_str(next);
        }
        _ => *slot = Some(next.to_owned()),
    }
}

fn effective_message_format(user_format: Option<&str>) -> (String, bool) {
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
