//! S1 Cargo request resolution: `--no-store`, profile, workspace, target directory, and `RequestDigest` (D46, D51).

use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

use receipt::keys::Pin;
use receipt::request::{CommandRequest, RequestDigest};

use crate::cargo_1_101::{self, MessageFormat};

/// Resolved parameters for one `crab` Cargo command request.
pub struct CargoRequest {
    /// Arguments passed to the pinned Cargo child (with `--no-store` removed and JSON format injected).
    pub cargo_args: Vec<OsString>,
    /// Resolved compilation target triples for this invocation.
    pub targets: Vec<String>,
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
    /// Authenticated unit receipts beside Cargo's build fingerprints.
    pub unit_receipts_dir: PathBuf,
    /// Nonempty compiler wrapper setting names in byte order.
    pub ignored_wrappers: Vec<String>,
    /// Request digest identifying `<request_digest>.json` and `no-store/<request_digest>`.
    pub request_digest: RequestDigest,
    /// Embedded toolchain pin.
    pub pin: Pin,
}

#[derive(Debug)]
pub(super) enum RequestError {
    Io(io::Error),
    Conflict,
    InvalidFormat,
}

impl From<io::Error> for RequestError {
    fn from(error: io::Error) -> Self {
        Self::Io(error)
    }
}

fn ignored_wrappers() -> Vec<String> {
    [
        "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
        "CARGO_BUILD_RUSTC_WRAPPER",
        "RUSTC_WORKSPACE_WRAPPER",
        "RUSTC_WRAPPER",
    ]
    .into_iter()
    .filter(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
    .map(str::to_owned)
    .collect()
}

impl CargoRequest {
    pub(super) fn prepare_receipts(&self) -> Result<(), PathBuf> {
        if self.receipts_dir != self.unit_receipts_dir {
            crate::receipt_auth::open_contained_receipts_dir(&self.receipts_dir)
                .map_err(|_| self.receipts_dir.clone())?;
        }
        let build_dir = self
            .unit_receipts_dir
            .parent()
            .and_then(Path::parent)
            .ok_or_else(|| self.unit_receipts_dir.clone())?;
        crate::receipt_auth::ensure_private_receipts_tree(build_dir, &self.unit_receipts_dir)
            .map_err(|_| self.unit_receipts_dir.clone())?;
        Ok(())
    }

    /// Resolves `args` (`[command, ...]`) against the current working directory, `targets`, and `pin`.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the working directory or canonical `RequestDigest` cannot be resolved.
    /// Rejects invalid or conflicting message formats before invoking Cargo.
    pub(super) fn resolve(
        pin: Pin,
        targets: &[String],
        args: &[OsString],
    ) -> Result<CargoRequest, RequestError> {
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
            build_cargo_args(&command, before_dash, dash_tail)?;
        let (workspace, target_dir, build_dir) =
            resolve_workspace_and_target_dir(scan, &cwd, json_stream);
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
            targets: targets.to_vec(),
            execution,
            no_store,
            json_stream,
            user_wants_json_stdout,
            profile,
            target_dir,
            receipts_dir,
            unit_receipts_dir: build_dir.join("crabinary/receipts"),
            ignored_wrappers: ignored_wrappers(),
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

fn add_format(format: &mut Option<MessageFormat>, value: &str) -> Result<(), RequestError> {
    for token in value.split(',') {
        let next =
            cargo_1_101::effective_message_format(token).ok_or(RequestError::InvalidFormat)?;
        if format.is_some_and(|old| old != next) {
            return Err(RequestError::Conflict);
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
) -> Result<usize, RequestError> {
    let arg = &args[idx];
    if arg == "--no-store" {
        return Ok(1);
    }
    let (value, step) = if arg == "--message-format" {
        let value = args
            .get(idx + 1)
            .and_then(|v| v.to_str())
            .ok_or(RequestError::InvalidFormat)?;
        (value, 2)
    } else if let Some(value) = arg
        .to_str()
        .and_then(|v| v.strip_prefix("--message-format="))
    {
        (value, 1)
    } else {
        let end = (idx + cargo_1_101::cargo_option_step(args, idx)).min(args.len());
        out.extend_from_slice(&args[idx..end]);
        return Ok(end - idx);
    };
    add_format(format, value)?;
    if *format == Some(MessageFormat::Json) {
        out.extend_from_slice(&args[idx..idx + step]);
    }
    Ok(step)
}

fn build_cargo_args(
    command: &str,
    before_dash: &[OsString],
    dash_tail: &[OsString],
) -> Result<(Vec<OsString>, bool, bool), RequestError> {
    let (options, positional) = before_dash.split_at(cargo_option_len(command, before_dash));
    let stream = !cargo_1_101::has_help_or_version(options);
    let mut out = Vec::with_capacity(before_dash.len() + dash_tail.len() + 2);
    out.push(OsString::from(command));
    let mut format = None;
    let mut idx = 0;
    while idx < options.len() {
        idx += consume_option(options, idx, &mut format, &mut out)?;
    }
    let user_json = format == Some(MessageFormat::Json);
    if stream && !user_json {
        let flag = match format {
            Some(MessageFormat::Short) => {
                "--message-format=json-diagnostic-short,json-render-diagnostics"
            }
            _ => "--message-format=json-render-diagnostics",
        };
        out.insert(1, OsString::from(flag));
    }
    out.extend_from_slice(positional);
    out.extend_from_slice(dash_tail);
    Ok((out, stream, stream && user_json))
}

fn resolve_workspace_and_target_dir(
    before_dash: &[OsString],
    cwd: &Path,
    query_metadata: bool,
) -> (PathBuf, PathBuf, PathBuf) {
    let explicit_target =
        cargo_1_101::explicit_flag_path(before_dash, "--target-dir", "--target-dir=", None)
            .map(|p| resolve_path(cwd, &p));
    let probed = query_metadata
        .then(|| {
            cargo_1_101::query_workspace_and_target_dir(
                before_dash,
                cwd,
                explicit_target.as_deref(),
            )
        })
        .flatten();
    if let Some((workspace, meta_target, build_dir)) = probed {
        let raw_target = explicit_target.unwrap_or(meta_target);
        return (
            normalize_absolute(&workspace),
            normalize_absolute(&raw_target),
            normalize_absolute(&build_dir),
        );
    }
    let fallback_ws = fallback_workspace_dir(before_dash, cwd);
    let raw_target = explicit_target
        .or_else(|| cargo_1_101::configured_target_dir(before_dash, cwd))
        .unwrap_or_else(|| fallback_ws.join("target"));
    let target = normalize_absolute(&raw_target);
    (normalize_absolute(&fallback_ws), target.clone(), target)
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
    let comps: Vec<Component<'_>> = path.components().collect();
    for split in (1..=comps.len()).rev() {
        let prefix: PathBuf = comps[..split].iter().collect();
        if let Ok(mut base) = prefix.canonicalize() {
            base.extend(comps[split..].iter().copied().map(Component::as_os_str));
            return clean_components(&base);
        }
    }
    clean_components(path)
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
