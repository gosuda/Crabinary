//! Pinned Cargo 1.101.0 CLI `--` splitting and `--message-format` argument decoding and rewriting.

use std::ffi::OsString;

use super::{
    effective_message_format, has_help_or_version, run_cargo_option_len, run_double_dash_position,
};

/// Normalized Cargo child argv and stdout stream expectations for one Cargo invocation.
pub(crate) struct NormalizedCargoInvocation {
    /// Complete argv starting with the Cargo subcommand name (`["build", "--message-format=...", ...]`).
    pub(crate) cargo_args: Vec<OsString>,
    /// Whether Cargo's stdout emits JSON messages (`false` for `--help` / `--version`).
    pub(crate) json_stream: bool,
    /// Whether the caller explicitly requested JSON messages on stdout.
    pub(crate) user_wants_json_stdout: bool,
}

/// Splits `after_cmd` at pinned Cargo 1.101.0's `--` boundary and isolates the Cargo option prefix
/// `(before_dash, cargo_options_prefix, dash_tail)`.
#[must_use]
pub(crate) fn split_command_args<'a>(
    command: &str,
    after_cmd: &'a [OsString],
) -> (&'a [OsString], &'a [OsString], &'a [OsString]) {
    let (before_dash, dash_tail) = split_at_double_dash(command, after_cmd);
    let option_len = if command == "run" {
        run_cargo_option_len(before_dash)
    } else {
        before_dash.len()
    };
    (before_dash, &before_dash[..option_len], dash_tail)
}

fn split_at_double_dash<'a>(
    command: &str,
    args: &'a [OsString],
) -> (&'a [OsString], &'a [OsString]) {
    if command == "run" {
        return match run_double_dash_position(args) {
            Some(pos) => (&args[..pos], &args[pos..]),
            None => (args, &[]),
        };
    }
    match args.iter().position(|arg| arg.to_str() == Some("--")) {
        Some(pos) => (&args[..pos], &args[pos..]),
        None => (args, &[]),
    }
}

/// Decodes `--message-format <FMT>` and `--message-format=<FMT>` from Cargo's option prefix
/// and synthesizes the normalized Cargo child argv.
#[must_use]
pub(crate) fn normalize_cargo_invocation(
    command: &str,
    before_dash: &[OsString],
    dash_tail: &[OsString],
) -> NormalizedCargoInvocation {
    let cargo_end = if command == "run" {
        run_cargo_option_len(before_dash)
    } else {
        before_dash.len()
    };
    let help_or_version = has_help_or_version(&before_dash[..cargo_end]);
    let (filtered_args, user_format) = extract_message_format_args(before_dash, cargo_end);
    let mut cargo_args = Vec::with_capacity(filtered_args.len() + dash_tail.len() + 2);
    cargo_args.push(OsString::from(command));
    if help_or_version {
        cargo_args.extend(filtered_args);
        cargo_args.extend_from_slice(dash_tail);
        return NormalizedCargoInvocation {
            cargo_args,
            json_stream: false,
            user_wants_json_stdout: false,
        };
    }
    let (format_flag, user_wants_json_stdout) = effective_message_format(user_format.as_deref());
    cargo_args.push(OsString::from(format_flag));
    cargo_args.extend(filtered_args);
    cargo_args.extend_from_slice(dash_tail);
    NormalizedCargoInvocation {
        cargo_args,
        json_stream: true,
        user_wants_json_stdout,
    }
}

fn extract_message_format_args(
    before_dash: &[OsString],
    cargo_end: usize,
) -> (Vec<OsString>, Option<String>) {
    let mut args = Vec::with_capacity(before_dash.len());
    let mut user_format = None;
    let mut idx = 0;
    while idx < before_dash.len() {
        if idx >= cargo_end {
            args.extend_from_slice(&before_dash[idx..]);
            break;
        }
        idx += consume_one_cargo_option(before_dash, idx, &mut args, &mut user_format);
    }
    (args, user_format)
}

fn consume_one_cargo_option(
    before_dash: &[OsString],
    idx: usize,
    args: &mut Vec<OsString>,
    user_format: &mut Option<String>,
) -> usize {
    let text = before_dash[idx].to_str();
    if text == Some("--message-format")
        && let Some(val) = before_dash.get(idx + 1).and_then(|v| v.to_str())
    {
        *user_format = Some(val.to_owned());
        return 2;
    }
    if let Some(val) = text.and_then(|word| word.strip_prefix("--message-format=")) {
        *user_format = Some(val.to_owned());
        return 1;
    }
    args.push(before_dash[idx].clone());
    1
}
