//! S1 Cargo request resolution: `--no-store`, profile, workspace, target directory, and `RequestDigest` (D46, D51).

use std::ffi::OsString;
use std::io;
use std::path::{Component, Path, PathBuf};

use receipt::keys::Pin;
use receipt::request::{CommandRequest, RequestDigest};

use super::config;
use crate::cargo_1_101;

/// Whether a Cargo command only builds/checks artifacts or also executes compiled runtime code.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExecutionKind {
    /// Builds or checks artifacts without executing user code (`build`, `check`, `--no-run`).
    BuildOnly,
    /// Executes compiled runtime code (`run`, or `test`/`bench` without `--no-run`).
    RunsCode,
}

/// Resolved parameters for one `crab` Cargo command request.
pub struct CargoRequest {
    /// Arguments passed to the pinned Cargo child (with `--no-store` removed and JSON format injected).
    pub cargo_args: Vec<OsString>,
    /// Compile-only JSON arguments used to validate a terminal runtime command before direct execution.
    pub validation_args: Vec<OsString>,
    /// Original runtime arguments with `--no-store` removed, used when terminal stdout can be inherited directly.
    pub terminal_args: Vec<OsString>,
    /// Whether `--no-store` was requested before `--`.
    pub no_store: bool,
    /// Whether `--message-format=json...` is active on Cargo's stdout.
    pub json_stream: bool,
    /// Whether the caller explicitly asked for JSON on stdout.
    pub user_wants_json_stdout: bool,
    /// Whether this command only builds artifacts or executes compiled runtime code.
    pub execution: ExecutionKind,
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
    pub fn resolve(pin: Pin, args: &[OsString]) -> io::Result<CargoRequest> {
        let cwd = platform::process::working_directory()?;
        let command = args
            .first()
            .map_or_else(String::new, |word| word.to_string_lossy().into_owned());
        let after_cmd = args.get(1..).unwrap_or(&[]);
        let (before_dash, dash_tail) = split_at_double_dash(after_cmd);
        let no_store = before_dash
            .iter()
            .any(|arg| arg.to_str() == Some("--no-store"));
        let profile = selected_profile(&command, before_dash);
        let execution = execution_kind(&command, before_dash);
        let (cargo_args, json_stream, user_wants_json_stdout) =
            build_cargo_args(&command, before_dash, dash_tail);
        let (validation_command, validation_before_dash) =
            compile_only_command_args(&command, before_dash);
        let (validation_args, _, _) =
            build_cargo_args(&validation_command, &validation_before_dash, &[]);
        let terminal_args = direct_runtime_args(&command, before_dash, dash_tail);
        let (workspace, target_dir) =
            resolve_workspace_and_target_dir(before_dash, &cwd, json_stream);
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
            validation_args,
            terminal_args,
            no_store,
            json_stream,
            user_wants_json_stdout,
            execution,
            profile,
            target_dir,
            receipts_dir,
            request_digest,
            pin,
        })
    }
}

fn split_at_double_dash(args: &[OsString]) -> (&[OsString], &[OsString]) {
    if let Some(pos) = args.iter().position(|arg| arg.to_str() == Some("--")) {
        (&args[..pos], &args[pos..])
    } else {
        (args, &[])
    }
}

struct FilteredBeforeDash {
    args: Vec<OsString>,
    help_or_version: bool,
    user_format: Option<String>,
}

fn filter_before_dash(before_dash: &[OsString]) -> FilteredBeforeDash {
    let mut out = FilteredBeforeDash {
        args: Vec::with_capacity(before_dash.len()),
        help_or_version: false,
        user_format: None,
    };
    let mut idx = 0;
    while idx < before_dash.len() {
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
    if matches!(text, Some("-h" | "--help" | "-V" | "--version")) {
        out.help_or_version = true;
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

fn compile_only_command_args(command: &str, before_dash: &[OsString]) -> (String, Vec<OsString>) {
    let mut compile_before = before_dash.to_vec();
    let compile_command = if command == "run" {
        String::from("build")
    } else {
        if (command == "test" || command == "bench") && !cargo_1_101::has_no_run_flag(before_dash) {
            compile_before.insert(0, OsString::from("--no-run"));
        }
        command.to_owned()
    };
    (compile_command, compile_before)
}

fn direct_runtime_args(
    command: &str,
    before_dash: &[OsString],
    dash_tail: &[OsString],
) -> Vec<OsString> {
    let mut out = Vec::with_capacity(before_dash.len() + dash_tail.len() + 1);
    out.push(OsString::from(command));
    out.extend(
        before_dash
            .iter()
            .filter(|arg| arg.to_str() != Some("--no-store"))
            .cloned(),
    );
    out.extend_from_slice(dash_tail);
    out
}

fn build_cargo_args(
    command: &str,
    before_dash: &[OsString],
    dash_tail: &[OsString],
) -> (Vec<OsString>, bool, bool) {
    let filtered = filter_before_dash(before_dash);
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

fn selected_profile(command: &str, before_dash: &[OsString]) -> String {
    if let Some(explicit) = explicit_flag_string(before_dash, "--profile", "--profile=") {
        return explicit;
    }
    let release = cargo_1_101::has_release_flag(command, before_dash);
    default_profile(command, release)
}

fn execution_kind(command: &str, before_dash: &[OsString]) -> ExecutionKind {
    let runs = command == "run"
        || ((command == "test" || command == "bench")
            && !cargo_1_101::has_no_run_flag(before_dash));
    if runs {
        ExecutionKind::RunsCode
    } else {
        ExecutionKind::BuildOnly
    }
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

fn explicit_flag_string(before_dash: &[OsString], flag: &str, prefix: &str) -> Option<String> {
    explicit_flag_path(before_dash, flag, prefix).map(|p| p.to_string_lossy().into_owned())
}

fn resolve_workspace_and_target_dir(
    before_dash: &[OsString],
    cwd: &Path,
    query_metadata: bool,
) -> (PathBuf, PathBuf) {
    let explicit_target = explicit_flag_path(before_dash, "--target-dir", "--target-dir=")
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
        .or_else(|| config::configured_target_dir(before_dash, cwd))
        .unwrap_or_else(|| fallback_ws.join("target"));
    (
        normalize_absolute(&fallback_ws),
        normalize_absolute(&raw_target),
    )
}

fn fallback_workspace_dir(before_dash: &[OsString], cwd: &Path) -> PathBuf {
    cargo_1_101::manifest_path(before_dash)
        .map(|path| resolve_path(cwd, Path::new(&path)))
        .and_then(|manifest| manifest.parent().map(Path::to_path_buf))
        .unwrap_or_else(|| cwd.to_path_buf())
}

fn explicit_flag_path(before_dash: &[OsString], flag: &str, prefix: &str) -> Option<PathBuf> {
    let mut found = None;
    let mut idx = 0;
    while idx < before_dash.len() {
        let text = before_dash[idx].to_str();
        if text == Some(flag) {
            found = before_dash.get(idx + 1).map(PathBuf::from).or(found);
            idx += 2;
            continue;
        }
        if let Some(rest) = text.and_then(|word| word.strip_prefix(prefix)) {
            found = Some(PathBuf::from(rest));
        }
        idx += 1;
    }
    found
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
mod tests {
    use std::ffi::OsString;

    use super::{ExecutionKind, execution_kind, selected_profile};

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn check_selected_profile_and_executes_runtime() {
        assert_eq!(selected_profile("build", &os_args(&["-qr"])), "release");
        assert_eq!(selected_profile("build", &os_args(&["-mr"])), "dev");
        assert_eq!(
            selected_profile("build", &os_args(&["--profile", "fast"])),
            "fast"
        );
        assert_eq!(selected_profile("bench", &os_args(&["-r"])), "bench");
        assert_eq!(selected_profile("test", &os_args(&["-qr"])), "release");
        assert_eq!(
            execution_kind("run", &os_args(&["--offline"])),
            ExecutionKind::RunsCode
        );
        assert_eq!(
            execution_kind("test", &os_args(&["--offline"])),
            ExecutionKind::RunsCode
        );
        assert_eq!(
            execution_kind("bench", &os_args(&["--offline"])),
            ExecutionKind::RunsCode
        );
        assert_eq!(
            execution_kind("test", &os_args(&["--no-run", "-qr"])),
            ExecutionKind::BuildOnly
        );
        assert_eq!(
            execution_kind("bench", &os_args(&["--no-run"])),
            ExecutionKind::BuildOnly
        );
        assert_eq!(
            execution_kind("build", &os_args(&["-qr"])),
            ExecutionKind::BuildOnly
        );
        assert_eq!(
            execution_kind("check", &os_args(&["-qr"])),
            ExecutionKind::BuildOnly
        );
        assert_eq!(
            execution_kind("test", &os_args(&["--", "--no-run"])),
            ExecutionKind::RunsCode
        );
    }

    #[test]
    fn selected_profile_and_executes_runtime_follow_cargo_flags() {
        check_selected_profile_and_executes_runtime();
    }
}
