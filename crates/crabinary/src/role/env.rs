//! Compiler role CLI flags, `-vV` policy output and glibc TLS re-execution helpers.

use std::ffi::{OsStr, OsString};
use std::io::Write as _;
use std::path::PathBuf;

pub(super) fn version_status(args: &[OsString]) -> Option<u8> {
    if args.len() == 1 && args[0].as_os_str() == OsStr::new("-vV") {
        return print_version();
    }
    None
}

pub(super) fn needs_reexec() -> bool {
    let has_reexec = std::env::var_os("CRABINARY_TLS_REEXEC").as_deref() == Some(OsStr::new("1"));
    platform::process::glibc_optional_static_tls_reexec_required() && !has_reexec
}

pub(super) fn reexec(args: &[OsString]) -> u8 {
    let Ok(exe) = platform::process::current_executable() else {
        return 101;
    };
    let mut command = std::process::Command::new(&exe);
    command.args(args).env("CRABINARY_TLS_REEXEC", "1");
    platform::process::configure_glibc_optional_static_tls(&mut command);
    match command.status() {
        Ok(status) => status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(101),
        Err(_) => 101,
    }
}

pub(super) fn target_of(args: &[OsString]) -> String {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "--target"
            && let Some(next) = iter.next().and_then(|val| val.to_str())
        {
            return next.to_owned();
        }
        if let Some(value) = text.strip_prefix("--target=") {
            return value.to_owned();
        }
    }
    platform::host::HOST_TRIPLE.to_owned()
}

pub(super) fn has_preclassified_emit(args: &[OsString]) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if let Some(spec) = text.strip_prefix("--emit=")
            && emit_spec_is_reference_only(spec)
        {
            return true;
        }
        if text == "--emit"
            && let Some(spec) = iter.next().and_then(|val| val.to_str())
            && emit_spec_is_reference_only(spec)
        {
            return true;
        }
    }
    false
}

pub(super) fn invocation_args(args: &[OsString]) -> Vec<OsString> {
    let mut full_args = Vec::with_capacity(args.len() + 1);
    full_args.push(
        platform::process::current_executable()
            .ok()
            .and_then(|path| path.file_name().map(OsStr::to_os_string))
            .unwrap_or_default(),
    );
    full_args.extend(args.iter().cloned());
    full_args
}

fn emit_spec_is_reference_only(spec: &str) -> bool {
    spec.split(',').any(|entry| {
        let kind = entry.split('=').next().unwrap_or_default();
        matches!(kind, "obj" | "asm" | "llvm-bc" | "llvm-ir" | "mir")
    })
}

fn pin_rustc() -> Option<PathBuf> {
    Some(platform::artifact::toolchain_executable(
        &platform::host::pin_in(platform::host::rustup_home()?),
        "rustc",
    ))
}

fn version_text() -> Option<String> {
    let output = std::process::Command::new(pin_rustc()?)
        .arg("-vV")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    String::from_utf8(output.stdout).ok()
}

fn request_policy() -> Option<String> {
    match std::env::var("CRABINARY_REQUEST_POLICY") {
        Ok(value) if !value.is_empty() => Some(value),
        _ => {
            let authority = platform::fs::authority_directory();
            crate::policy::compute(authority.as_deref(), &[]).ok()
        }
    }
}

fn print_version() -> Option<u8> {
    let text = version_text()?;
    let policy = request_policy()?;
    let mut stdout = std::io::stdout().lock();
    stdout.write_all(text.as_bytes()).ok()?;
    if !text.ends_with('\n') {
        stdout.write_all(b"\n").ok()?;
    }
    writeln!(stdout, "crabinary-policy: {policy}").ok()?;
    stdout.flush().ok()?;
    Some(0)
}
