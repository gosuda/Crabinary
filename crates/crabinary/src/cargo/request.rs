//! S1 Cargo request resolution: `--no-store`, profile, workspace, target directory, and `RequestDigest` (D46, D51).

use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

use receipt::keys::Pin;
use receipt::request::{CommandRequest, RequestDigest};

use crate::cargo_1_101;

/// Whether the selected runtime artifact targets this host.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum RuntimeTarget {
    /// The sole compilation target is the host triple.
    Host,
    /// Any other or multiple compilation targets.
    Other,
}

/// Resolved parameters for one `crab` Cargo command request.
pub struct CargoRequest {
    /// Arguments passed to the pinned Cargo child (with `--no-store` removed and JSON format injected).
    pub cargo_args: Vec<OsString>,
    /// Whether the selected runtime artifact targets this host.
    pub runtime_target: RuntimeTarget,
    /// Whether this command only builds artifacts or executes compiled runtime code.
    pub execution: cargo_1_101::ExecutionKind,
    /// Whether `--no-store` was requested before `--`.
    pub no_store: bool,
    /// Whether `--message-format=json...` is active on Cargo's stdout.
    pub json_stream: bool,
    /// Whether the caller explicitly asked for JSON on stdout.
    pub user_wants_json_stdout: bool,
    /// Selected Cargo profile name (`dev`, `release`, `test`, `bench`, or `--profile`).
    pub profile: String,
    /// Canonicalized/normalized target directory.
    pub target_dir: PathBuf,
    /// `<target_dir>/crabinary/receipts` directory.
    pub receipts_dir: PathBuf,
    /// Request digest identifying `<request_digest>.json` and `no-store/<request_digest>`.
    pub request_digest: RequestDigest,
    /// Embedded toolchain pin.
    pub pin: Pin,
}

impl CargoRequest {
    /// Resolves `args` (`[command, ...]`) against the current working directory and `pin`.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the working directory or canonical `RequestDigest` cannot be resolved.
    pub fn resolve(
        pin: Pin,
        args: &[OsString],
        runtime_target: RuntimeTarget,
    ) -> io::Result<CargoRequest> {
        let cwd = platform::process::working_directory()?;
        let command = args
            .first()
            .map_or_else(String::new, |word| word.to_string_lossy().into_owned());
        let after_cmd = args.get(1..).unwrap_or(&[]);
        let (before_dash, dash_tail) = split_at_double_dash(&command, after_cmd);
        let scan_len = cargo_option_len(&command, before_dash);
        let scan = &before_dash[..scan_len];
        let no_store = scan.iter().any(|arg| arg.to_str() == Some("--no-store"));
        let profile = cargo_1_101::selected_profile(&command, scan);
        let execution = cargo_1_101::execution_kind(&command, scan);
        let (cargo_args, json_stream, user_wants_json_stdout) =
            build_cargo_args(&command, before_dash, dash_tail);
        let (workspace, target_dir) = resolve_workspace_and_target_dir(scan, &cwd, json_stream);
        let request_digest = RequestDigest::of(&CommandRequest {
            command: &command,
            args: after_cmd,
            cwd: &cwd,
            workspace: &workspace,
            target_dir: &target_dir,
            profile: &profile,
            pin,
        })?;
        let receipts_dir = target_dir.join("crabinary").join("receipts");
        Ok(CargoRequest {
            cargo_args,
            runtime_target,
            execution,
            no_store,
            json_stream,
            user_wants_json_stdout,
            profile,
            target_dir,
            receipts_dir,
            request_digest,
            pin,
        })
    }
}

fn split_at_double_dash<'a>(
    command: &str,
    args: &'a [OsString],
) -> (&'a [OsString], &'a [OsString]) {
    if command == "run" {
        return match cargo_1_101::run_double_dash_position(args) {
            Some(pos) => (&args[..pos], &args[pos..]),
            None => (args, &[]),
        };
    }
    if let Some(pos) = args.iter().position(|arg| arg.to_str() == Some("--")) {
        (&args[..pos], &args[pos..])
    } else {
        (args, &[])
    }
}

fn cargo_option_len(command: &str, before_dash: &[OsString]) -> usize {
    if command == "run" {
        cargo_1_101::run_cargo_option_len(before_dash)
    } else {
        before_dash.len()
    }
}

struct FilteredBeforeDash {
    args: Vec<OsString>,
    help_or_version: bool,
    user_format: Option<String>,
}

fn filter_before_dash(command: &str, before_dash: &[OsString]) -> FilteredBeforeDash {
    let cargo_end = cargo_option_len(command, before_dash);
    let mut out = FilteredBeforeDash {
        args: Vec::with_capacity(before_dash.len()),
        help_or_version: cargo_1_101::has_help_or_version(&before_dash[..cargo_end]),
        user_format: None,
    };
    let mut idx = 0;
    while idx < before_dash.len() {
        if idx >= cargo_end {
            out.args.extend_from_slice(&before_dash[idx..]);
            break;
        }
        idx += consume_one_before_dash(before_dash, idx, &mut out);
    }
    out
}

fn consume_one_before_dash(
    before_dash: &[OsString],
    idx: usize,
    out: &mut FilteredBeforeDash,
) -> usize {
    let text = before_dash[idx].to_str();
    if text == Some("--no-store") {
        return 1;
    }
    if text == Some("--message-format")
        && let Some(val) = before_dash.get(idx + 1).and_then(|v| v.to_str())
    {
        out.user_format = Some(val.to_owned());
        return 2;
    }
    if let Some(val) = text.and_then(|word| word.strip_prefix("--message-format=")) {
        out.user_format = Some(val.to_owned());
        return 1;
    }
    out.args.push(before_dash[idx].clone());
    1
}

fn build_cargo_args(
    command: &str,
    before_dash: &[OsString],
    dash_tail: &[OsString],
) -> (Vec<OsString>, bool, bool) {
    let filtered = filter_before_dash(command, before_dash);
    let mut out = Vec::with_capacity(filtered.args.len() + dash_tail.len() + 2);
    out.push(OsString::from(command));
    if filtered.help_or_version {
        out.extend(filtered.args);
        out.extend_from_slice(dash_tail);
        return (out, false, false);
    }
    let (format_flag, user_json) =
        cargo_1_101::effective_message_format(filtered.user_format.as_deref());
    out.push(OsString::from(format_flag));
    out.extend(filtered.args);
    out.extend_from_slice(dash_tail);
    (out, true, user_json)
}

fn resolve_workspace_and_target_dir(
    before_dash: &[OsString],
    cwd: &Path,
    query_metadata: bool,
) -> (PathBuf, PathBuf) {
    let explicit_target =
        cargo_1_101::explicit_flag_path(before_dash, "--target-dir", "--target-dir=", None)
            .map(|p| resolve_path(cwd, &p));
    let probed = query_metadata
        .then(|| cargo_1_101::query_workspace_and_target_dir(before_dash, cwd))
        .flatten();
    if let Some((workspace, meta_target)) = probed {
        let raw_target = explicit_target.unwrap_or(meta_target);
        return (
            normalize_absolute(&workspace),
            normalize_absolute(&raw_target),
        );
    }
    let fallback_ws = fallback_workspace_dir(before_dash, cwd);
    let raw_target = explicit_target
        .or_else(|| cargo_1_101::configured_target_dir(before_dash, cwd))
        .unwrap_or_else(|| fallback_ws.join("target"));
    (
        normalize_absolute(&fallback_ws),
        normalize_absolute(&raw_target),
    )
}

fn fallback_workspace_dir(before_dash: &[OsString], cwd: &Path) -> PathBuf {
    cargo_1_101::explicit_flag_path(
        before_dash,
        "--manifest-path",
        "--manifest-path=",
        Some('m'),
    )
    .map(|path| resolve_path(cwd, &path))
    .and_then(|manifest| manifest.parent().map(Path::to_path_buf))
    .unwrap_or_else(|| cwd.to_path_buf())
}

fn resolve_path(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn normalize_absolute(path: &Path) -> PathBuf {
    let cleaned = clean_components(path);
    let mut suffix = Vec::new();
    let mut cursor = cleaned.as_path();
    while !cursor.exists() {
        let Some(name) = cursor.file_name() else {
            break;
        };
        suffix.push(name.to_os_string());
        let Some(parent) = cursor.parent() else {
            break;
        };
        cursor = parent;
    }
    let mut base = cursor
        .canonicalize()
        .unwrap_or_else(|_| clean_components(cursor));
    for part in suffix.into_iter().rev() {
        base.push(part);
    }
    clean_components(&base)
}

fn clean_components(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            Component::CurDir => {}
            Component::ParentDir => {
                let _ = out.pop();
            }
            other => out.push(other.as_os_str()),
        }
    }
    out
}

#[cfg(test)]
mod tests;
