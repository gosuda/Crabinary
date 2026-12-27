//! S1 Cargo request resolution: `--no-store`, profile, workspace, target directory, and `RequestDigest` (D46, D51).

use std::ffi::OsString;
use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use receipt::keys::Pin;
use receipt::request::{CommandRequest, RequestDigest};

/// Resolved parameters for one `crab` Cargo command request.
pub struct CargoRequest {
    /// Arguments passed to the pinned Cargo child (with `--no-store` removed and JSON format injected).
    pub cargo_args: Vec<OsString>,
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
        let (workspace, target_dir) = resolve_workspace_and_target_dir(before_dash, &cwd);
        let request_digest = RequestDigest::of(&CommandRequest {
            command: &command,
            args: after_cmd,
            cwd: &cwd,
            workspace: &workspace,
            target_dir: &target_dir,
            profile: &profile,
            pin,
        })?;
        let (cargo_args, json_stream, user_wants_json_stdout) =
            build_cargo_args(&command, before_dash, dash_tail);
        let receipts_dir = target_dir.join("crabinary").join("receipts");
        Ok(CargoRequest {
            cargo_args,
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
    let (format_flag, user_json) = effective_message_format(filtered.user_format.as_deref());
    out.push(OsString::from(format_flag));
    out.extend(filtered.args);
    out.extend_from_slice(dash_tail);
    (out, true, user_json)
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

fn selected_profile(command: &str, before_dash: &[OsString]) -> String {
    if let Some(explicit) = explicit_flag_string(before_dash, "--profile", "--profile=") {
        return explicit;
    }
    let release = before_dash
        .iter()
        .any(|arg| matches!(arg.to_str(), Some("--release" | "-r")));
    default_profile(command, release)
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

fn resolve_workspace_and_target_dir(before_dash: &[OsString], cwd: &Path) -> (PathBuf, PathBuf) {
    let manifest = explicit_flag_path(before_dash, "--manifest-path", "--manifest-path=")
        .map(|path| resolve_path(cwd, &path))
        .or_else(|| find_nearest_manifest(cwd));
    let package_dir = manifest.as_deref().and_then(Path::parent).unwrap_or(cwd);
    let workspace = find_workspace_root(package_dir);
    let raw_target = explicit_flag_path(before_dash, "--target-dir", "--target-dir=")
        .map(|path| resolve_path(cwd, &path))
        .or_else(|| env_target_dir(cwd))
        .unwrap_or_else(|| workspace.join("target"));
    (
        normalize_absolute(&workspace),
        normalize_absolute(&raw_target),
    )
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

fn env_target_dir(cwd: &Path) -> Option<PathBuf> {
    for var in ["CARGO_TARGET_DIR", "CARGO_BUILD_TARGET_DIR"] {
        if let Some(val) = std::env::var_os(var).filter(|v| !v.is_empty()) {
            return Some(resolve_path(cwd, Path::new(&val)));
        }
    }
    None
}

fn find_nearest_manifest(cwd: &Path) -> Option<PathBuf> {
    cwd.ancestors()
        .map(|dir| dir.join("Cargo.toml"))
        .find(|candidate| candidate.is_file())
}

fn find_workspace_root(package_dir: &Path) -> PathBuf {
    let mut root = package_dir.to_path_buf();
    for ancestor in package_dir.ancestors() {
        if let Ok(text) = fs::read_to_string(ancestor.join("Cargo.toml"))
            && has_workspace_table(&text)
        {
            root = ancestor.to_path_buf();
        }
    }
    root
}

fn has_workspace_table(toml_text: &str) -> bool {
    toml_text.lines().any(|line| {
        let trimmed = line.trim();
        trimmed == "[workspace]" || trimmed.starts_with("[workspace.")
    })
}

fn resolve_path(cwd: &Path, path: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn normalize_absolute(path: &Path) -> PathBuf {
    let mut suffix = Vec::new();
    let mut cursor = path;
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
