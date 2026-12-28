//! Compiler role `-vV` policy output, query passthrough, and glibc TLS re-execution helpers.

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
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt as _;
        let error = command.exec();
        eprintln!(
            "crab: EffectFailed: compiler role re-exec failed: {error}: check the executable"
        );
        101
    }
    #[cfg(not(unix))]
    match command.status() {
        Ok(status) => status
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(101),
        Err(_) => 101,
    }
}

pub(super) fn query_status(args: &[OsString]) -> Option<u8> {
    if !crate::compiler_1_101::is_query_invocation(args) {
        return None;
    }
    let output = std::process::Command::new(pin_rustc()?)
        .args(args)
        .status()
        .ok()?;
    Some(
        output
            .code()
            .and_then(|code| u8::try_from(code).ok())
            .unwrap_or(101),
    )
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

pub(super) fn request_policy() -> Option<String> {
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
    write_version_header(&mut stdout, &text, &policy)?;
    write_receipt_key_id(&mut stdout)?;
    write_no_store_run(&mut stdout)?;
    stdout.flush().ok()?;
    Some(0)
}

fn write_version_header(stdout: &mut impl std::io::Write, text: &str, policy: &str) -> Option<()> {
    stdout.write_all(text.as_bytes()).ok()?;
    if !text.ends_with('\n') {
        stdout.write_all(b"\n").ok()?;
    }
    writeln!(stdout, "crabinary-policy: {policy}").ok()
}

fn write_receipt_key_id(stdout: &mut impl std::io::Write) -> Option<()> {
    let key_id = std::env::var("CRABINARY_RECEIPT_KEY_ID")
        .ok()
        .filter(|val| !val.is_empty())
        .or_else(|| {
            crate::receipt_auth::load_role_key()
                .ok()
                .flatten()
                .map(|key| crate::receipt_auth::derive_receipt_key_id(&key))
        });
    match key_id {
        Some(id) => writeln!(stdout, "crabinary-receipt-key: {id}").ok(),
        None => Some(()),
    }
}

fn write_no_store_run(stdout: &mut impl std::io::Write) -> Option<()> {
    let Ok(run) = std::env::var("CRABINARY_NO_STORE_RUN") else {
        return Some(());
    };
    if run.is_empty() {
        return Some(());
    }
    writeln!(stdout, "crabinary-no-store-run: {run}").ok()
}
