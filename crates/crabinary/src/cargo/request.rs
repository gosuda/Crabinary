//! S1 Cargo request resolution: `--no-store`, profile, workspace, target directory, and `RequestDigest` (D46, D51).

use std::borrow::Cow;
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

impl From<cargo_1_101::CargoInvocationError> for RequestError {
    fn from(error: cargo_1_101::CargoInvocationError) -> Self {
        match error {
            cargo_1_101::CargoInvocationError::InvalidFormat => Self::InvalidFormat,
            cargo_1_101::CargoInvocationError::Conflict => Self::Conflict,
        }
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
        let (before_dash, scan, dash_tail) = cargo_1_101::split_command_args(&command, after_cmd);
        let stripped_before_dash = strip_crabinary_no_store(before_dash, scan.len());
        let removed = before_dash.len() - stripped_before_dash.len();
        let no_store = removed != 0;
        let stripped_scan = &stripped_before_dash[..scan.len() - removed];
        let profile = cargo_1_101::selected_profile(&command, stripped_scan);
        let execution = cargo_1_101::execution_kind(&command, stripped_scan);
        let normalized =
            cargo_1_101::normalize_cargo_invocation(&command, &stripped_before_dash, dash_tail)?;
        let (workspace, target_dir, build_dir) =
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
            unit_receipts_dir: build_dir.join("crabinary/receipts"),
            ignored_wrappers: ignored_wrappers(),
            request_digest,
            pin,
        })
    }
}

fn strip_crabinary_no_store(before_dash: &[OsString], option_len: usize) -> Cow<'_, [OsString]> {
    let options = &before_dash[..option_len];
    let mut retained = Vec::new();
    let mut start = 0;
    let mut idx = 0;
    while idx < options.len() {
        if options[idx] == "--no-store" {
            retained.extend_from_slice(&options[start..idx]);
            start = idx + 1;
        }
        idx += cargo_1_101::cargo_option_step(options, idx);
    }
    if start == 0 {
        return Cow::Borrowed(before_dash);
    }
    retained.extend_from_slice(&before_dash[start..]);
    Cow::Owned(retained)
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
