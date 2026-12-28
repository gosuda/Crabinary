//! Pinned Cargo 1.101.0 CLI `--` splitting and `--message-format` argument decoding and rewriting.

use std::ffi::OsString;

use super::{
    MessageFormat, cargo_option_step, effective_message_format, has_help_or_version,
    run_cargo_option_len, run_double_dash_position,
};

/// Rejected `--message-format` decoding in a Cargo invocation.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CargoInvocationError {
    /// A message-format token is not a pinned Cargo token.
    InvalidFormat,
    /// Repeated or comma-separated tokens name conflicting format families.
    Conflict,
}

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
///
/// `before_dash` must already have any Crabinary-only `--no-store` removed from its Cargo
/// option prefix. Repeated and comma-separated tokens must name one format family. User JSON
/// forms are forwarded verbatim in place; text forms are replaced by a synthesized JSON form
/// unless `--help` or `--version` is present.
pub(crate) fn normalize_cargo_invocation(
    command: &str,
    before_dash: &[OsString],
    dash_tail: &[OsString],
) -> Result<NormalizedCargoInvocation, CargoInvocationError> {
    let cargo_end = if command == "run" {
        run_cargo_option_len(before_dash)
    } else {
        before_dash.len()
    };
    let (options, positional) = before_dash.split_at(cargo_end);
    let stream = !has_help_or_version(options);
    let mut cargo_args = Vec::with_capacity(before_dash.len() + dash_tail.len() + 2);
    cargo_args.push(OsString::from(command));
    let mut format = None;
    let mut idx = 0;
    while idx < options.len() {
        idx += consume_option(options, idx, &mut format, &mut cargo_args)?;
    }
    let user_json = format == Some(MessageFormat::Json);
    if stream && !user_json {
        let flag = match format {
            Some(MessageFormat::Short) => {
                "--message-format=json-diagnostic-short,json-render-diagnostics"
            }
            _ => "--message-format=json-render-diagnostics",
        };
        cargo_args.insert(1, OsString::from(flag));
    }
    cargo_args.extend_from_slice(positional);
    cargo_args.extend_from_slice(dash_tail);
    Ok(NormalizedCargoInvocation {
        cargo_args,
        json_stream: stream,
        user_wants_json_stdout: stream && user_json,
    })
}

fn add_format(format: &mut Option<MessageFormat>, value: &str) -> Result<(), CargoInvocationError> {
    for token in value.split(',') {
        let next = effective_message_format(token).ok_or(CargoInvocationError::InvalidFormat)?;
        if format.is_some_and(|old| old != next) {
            return Err(CargoInvocationError::Conflict);
        }
        *format = Some(next);
    }
    Ok(())
}

fn consume_option(
    args: &[OsString],
    idx: usize,
    format: &mut Option<MessageFormat>,
    out: &mut Vec<OsString>,
) -> Result<usize, CargoInvocationError> {
    let arg = &args[idx];
    let (value, step) = if arg == "--message-format" {
        let value = args
            .get(idx + 1)
            .and_then(|value| value.to_str())
            .ok_or(CargoInvocationError::InvalidFormat)?;
        (value, 2)
    } else if let Some(value) = arg
        .to_str()
        .and_then(|v| v.strip_prefix("--message-format="))
    {
        (value, 1)
    } else {
        let end = (idx + cargo_option_step(args, idx)).min(args.len());
        out.extend_from_slice(&args[idx..end]);
        return Ok(end - idx);
    };
    add_format(format, value)?;
    if *format == Some(MessageFormat::Json) {
        out.extend_from_slice(&args[idx..idx + step]);
    }
    Ok(step)
}
