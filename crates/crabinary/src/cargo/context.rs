//! Context, policy file and Cargo child setup (D51, S1 task 16).

use std::ffi::{OsStr, OsString};
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::os::unix::ffi::OsStrExt as _;
use std::path::{Path, PathBuf};
use std::process::{Child, Command, Stdio};

use receipt::keys::Pin;
use receipt::request::{CommandRequest, RequestDigest};
use serde::Deserialize;

use super::message;

const TOOLCHAIN: &str = "toolchains/1.100.1-x86_64-unknown-linux-gnu";

const REMOVED_VARIABLES: [&str; 6] = [
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_RESTART",
    "CRABINARY_ADAPTER_COPY",
    "CRABINARY_REPORT_FD",
    "CRABINARY_REQUEST_POLICY",
];

const WRAPPER_VARIABLES: [&str; 4] = [
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "RUSTC_WRAPPER",
];

pub(super) struct Context {
    pub(super) prepared: message::Prepared,
    pub(super) target_dir: PathBuf,
    pub(super) receipts: PathBuf,
    /// Unit receipts and output index, kept beside the fingerprints that call a unit fresh.
    pub(super) unit_receipts: PathBuf,
    pub(super) profile: String,
    pub(super) policy: String,
    pub(super) pin: Pin,
    pub(super) request_digest: RequestDigest,
    pub(super) wrappers: Vec<String>,
}

pub(super) fn ignored_wrappers() -> Vec<String> {
    let mut wrappers: Vec<String> = WRAPPER_VARIABLES
        .into_iter()
        .filter(|name| std::env::var_os(name).is_some_and(|value| !value.is_empty()))
        .map(str::to_owned)
        .collect();
    wrappers.sort_unstable();
    wrappers
}

fn flag_value(args: &[OsString], flag: &str) -> Option<OsString> {
    let attached = format!("{flag}=");
    let boundary = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    let mut rest = args[1..boundary].iter();
    while let Some(arg) = rest.next() {
        if arg == flag {
            return rest.next().cloned();
        }
        if let Some(value) = arg.to_str().and_then(|text| text.strip_prefix(&attached)) {
            return Some(OsString::from(value));
        }
    }
    None
}

fn absolute(path: &Path, cwd: &Path) -> PathBuf {
    if path.is_absolute() {
        path.to_path_buf()
    } else {
        cwd.join(path)
    }
}

fn target_dir(args: &[OsString], cwd: &Path) -> PathBuf {
    if let Some(path) = flag_value(args, "--target-dir") {
        return absolute(Path::new(&path), cwd);
    }
    if let Some(path) = std::env::var_os("CARGO_TARGET_DIR").filter(|value| !value.is_empty()) {
        return absolute(Path::new(&path), cwd);
    }
    cwd.join("target")
}

fn forward_location_args(args: &[OsString], command: &mut Command) {
    let mut rest = args.iter().take_while(|arg| *arg != "--");
    while let Some(arg) = rest.next() {
        if arg == "--config" || arg == "--manifest-path" {
            command.arg(arg).args(rest.next());
        } else if arg.as_bytes().starts_with(b"--config=")
            || arg.as_bytes().starts_with(b"--manifest-path=")
        {
            command.arg(arg);
        }
    }
}

/// Cargo's build directory for this request; `None` when Cargo rejects the project.
fn build_dir(args: &[OsString]) -> Option<PathBuf> {
    #[derive(Deserialize)]
    struct Metadata {
        build_directory: PathBuf,
    }
    let mut command = Command::new(pinned_cargo().ok()?);
    command.args(["metadata", "--format-version=1", "--no-deps", "--offline"]);
    if let Some(dir) = flag_value(args, "--target-dir") {
        command.env("CARGO_TARGET_DIR", dir);
    }
    forward_location_args(args, &mut command);
    let output = command.output().ok()?;
    let metadata: Metadata = sonic_rs::from_slice(&output.stdout).ok()?;
    Some(metadata.build_directory)
}

fn profile_name(args: &[OsString]) -> String {
    if let Some(profile) = flag_value(args, "--profile").and_then(|value| value.into_string().ok())
    {
        return profile;
    }
    if args.iter().any(|arg| arg == "--release") {
        return "release".to_owned();
    }
    "dev".to_owned()
}

pub(super) fn resolve_policy(policy: Option<&str>) -> Option<String> {
    match policy.filter(|value| !value.is_empty()) {
        Some(value) => Some(value.to_owned()),
        None => crate::policy::compute(&[]).ok(),
    }
}

fn write_atomic(path: &Path, bytes: &[u8]) -> io::Result<()> {
    let parent = path.parent().unwrap_or(Path::new("."));
    fs::create_dir_all(parent)?;
    let temp = parent.join(format!(
        ".{}.{}.tmp",
        path.file_name().and_then(OsStr::to_str).unwrap_or("policy"),
        std::process::id()
    ));
    let result = (|| -> io::Result<()> {
        let mut file = File::create(&temp)?;
        file.write_all(bytes)?;
        file.sync_all()?;
        fs::rename(&temp, path)?;
        Ok(())
    })();
    if result.is_err() {
        let _ = fs::remove_file(&temp);
    }
    result
}

pub(super) fn write_policy(target_dir: &Path, policy: &str) -> Result<(), PathBuf> {
    let path = target_dir.join("crabinary").join("policy");
    write_atomic(&path, policy.as_bytes()).map_err(|_| path)
}

pub(super) fn build_context(
    args: &[OsString],
    prepared: message::Prepared,
    policy: String,
    pin: Pin,
    wrappers: Vec<String>,
) -> io::Result<Context> {
    let cwd = std::env::current_dir()?;
    let target_dir = target_dir(args, &cwd);
    let receipts = target_dir.join("crabinary").join("receipts");
    let build_dir = build_dir(args).unwrap_or_else(|| target_dir.clone());
    let unit_receipts = build_dir.join("crabinary").join("receipts");
    let profile = profile_name(args);
    let command = args
        .first()
        .map_or_default(|arg| arg.to_string_lossy().into_owned());
    let request_digest = RequestDigest::of(&CommandRequest {
        command: &command,
        args: args.get(1..).unwrap_or_default(),
        cwd: &cwd,
        workspace: &cwd,
        target_dir: &target_dir,
        profile: &profile,
        pin,
    })?;
    Ok(Context {
        prepared,
        target_dir,
        receipts,
        unit_receipts,
        profile,
        policy,
        pin,
        request_digest,
        wrappers,
    })
}

pub(super) fn pinned_cargo() -> io::Result<PathBuf> {
    let rustup_home = std::env::var_os("RUSTUP_HOME")
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME")
                .filter(|value| !value.is_empty())
                .map(|home| PathBuf::from(home).join(".rustup"))
        })
        .ok_or_else(|| {
            io::Error::new(
                io::ErrorKind::NotFound,
                "pinned cargo: neither RUSTUP_HOME nor HOME is set",
            )
        })?;
    let cargo = rustup_home.join(TOOLCHAIN).join("bin").join("cargo");
    if cargo.is_file() {
        return Ok(cargo);
    }
    Err(io::Error::new(
        io::ErrorKind::NotFound,
        format!("pinned cargo not found at {}", cargo.display()),
    ))
}

fn pinned_rustdoc(cargo: &Path) -> PathBuf {
    cargo.with_file_name("rustdoc")
}

pub(super) fn spawn_cargo(context: &Context) -> io::Result<Child> {
    let crab = std::env::current_exe()?;
    let cargo = pinned_cargo()?;
    let mut command = Command::new(&cargo);
    command.args(&context.prepared.args);
    command.env("RUSTC", crab);
    command.env("RUSTDOC", pinned_rustdoc(&cargo));
    command.env("CRABINARY_ROLE", "compiler");
    command.env("CARGO_CACHE_RUSTC_INFO", "0");
    command.env("RUSTC_WRAPPER", "");
    command.env("RUSTC_WORKSPACE_WRAPPER", "");
    command.env_remove("CARGO_BUILD_RUSTC_WRAPPER");
    command.env_remove("CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER");
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
    }
    command.env("CRABINARY_REQUEST_POLICY", &context.policy);
    command.env("CRABINARY_RECEIPTS", &context.unit_receipts);
    command.env("CRABINARY_PROFILE", &context.profile);
    if let Some(store) = store::Store::resolve_dir() {
        command.env("CRABINARY_STORE", store);
    }
    command
        .stdout(Stdio::piped())
        .stderr(Stdio::inherit())
        .spawn()
}

pub(super) fn report_wrappers(wrappers: &[String]) {
    if !wrappers.is_empty() {
        eprintln!(
            "crab: warning: ignored compiler wrapper: {}",
            wrappers.join(",")
        );
    }
}
