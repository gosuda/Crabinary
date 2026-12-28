//! S1 Cargo request resolution: `--no-store`, profile, workspace, target directory, and `RequestDigest` (D46, D51).

use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

use receipt::keys::Pin;
use receipt::request::{CommandRequest, RequestDigest};

use crate::cargo_1_101;

/// Resolved parameters for one `crab` Cargo command request.
pub struct CargoRequest {
    /// Arguments passed to the pinned Cargo child (with `--no-store` removed and JSON format injected).
    pub cargo_args: Vec<OsString>,
    /// Resolved compilation target triples for this invocation.
    pub targets: Vec<String>,
    /// Whether this command only builds artifacts or executes compiled runtime code.
    pub execution: cargo_1_101::ExecutionKind,
    /// Whether `--no-store` was requested inside the Cargo option prefix.
    pub no_store: bool,
    /// Whether Cargo's stdout emits structured JSON messages.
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
    /// Resolves `args` (`[command, ...]`) against the current working directory, `targets`, and `pin`.
    ///
    /// # Errors
    ///
    /// Returns an I/O error if the working directory or canonical `RequestDigest` cannot be resolved.
    pub fn resolve(pin: Pin, targets: &[String], args: &[OsString]) -> io::Result<CargoRequest> {
        let cwd = platform::process::working_directory()?;
        let command = args
            .first()
            .map_or_else(String::new, |word| word.to_string_lossy().into_owned());
        let after_cmd = args.get(1..).unwrap_or(&[]);
        let (before_dash, scan, dash_tail) = cargo_1_101::split_command_args(&command, after_cmd);
        let no_store = scan.iter().any(|arg| arg.to_str() == Some("--no-store"));
        let stripped_before_dash = strip_crabinary_no_store(before_dash, scan.len());
        let stripped_scan_len = scan.len()
            - scan
                .iter()
                .filter(|arg| arg.to_str() == Some("--no-store"))
                .count();
        let stripped_scan = &stripped_before_dash[..stripped_scan_len];
        let profile = cargo_1_101::selected_profile(&command, stripped_scan);
        let execution = cargo_1_101::execution_kind(&command, stripped_scan);
        let normalized =
            cargo_1_101::normalize_cargo_invocation(&command, &stripped_before_dash, dash_tail);
        let (workspace, target_dir) =
            resolve_workspace_and_target_dir(stripped_scan, &cwd, normalized.json_stream);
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
            cargo_args: normalized.cargo_args,
            targets: targets.to_vec(),
            execution,
            no_store,
            json_stream: normalized.json_stream,
            user_wants_json_stdout: normalized.user_wants_json_stdout,
            profile,
            target_dir,
            receipts_dir,
            request_digest,
            pin,
        })
    }
}

fn strip_crabinary_no_store(before_dash: &[OsString], option_len: usize) -> Vec<OsString> {
    let mut out = Vec::with_capacity(before_dash.len());
    for (idx, arg) in before_dash.iter().enumerate() {
        if idx < option_len && arg.to_str() == Some("--no-store") {
            continue;
        }
        out.push(arg.clone());
    }
    out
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
