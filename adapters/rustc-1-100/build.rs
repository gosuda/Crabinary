//! Embeds sysroot metadata and dual runtime library search paths for the Rust 1.100.1 adapter.

use std::env;
use std::process::{Command, ExitCode};

fn run_rustc(rustc: &str, arg: &str) -> Result<String, String> {
    let output = Command::new(rustc)
        .arg(arg)
        .output()
        .map_err(|err| format!("failed to run `{rustc} {arg}`: {err}"))?;
    if !output.status.success() {
        return Err(format!("`{rustc} {arg}` exited with {}", output.status));
    }
    String::from_utf8(output.stdout)
        .map_err(|err| format!("`{rustc} {arg}` emitted non-UTF-8 output: {err}"))
}

fn configure() -> Result<(), String> {
    println!("cargo::rerun-if-env-changed=RUSTC");
    let rustc = env::var("RUSTC").map_err(|err| format!("missing RUSTC: {err}"))?;
    let sysroot_raw = run_rustc(&rustc, "--print=sysroot")?;
    let sysroot = sysroot_raw.trim();
    if sysroot.is_empty() {
        return Err("rustc reported an empty sysroot".to_owned());
    }
    let version_info = run_rustc(&rustc, "-vV")?;
    let host = version_info
        .lines()
        .find_map(|line| line.strip_prefix("host:").map(str::trim))
        .filter(|value| !value.is_empty())
        .ok_or_else(|| "rustc -vV output lacked a host line".to_owned())?;

    println!("cargo::rustc-link-arg=-Wl,-rpath,{sysroot}/lib");
    println!("cargo::rustc-link-arg=-Wl,-rpath,{sysroot}/lib/rustlib/{host}/lib");
    println!("cargo::rustc-env=CRABINARY_DEFAULT_SYSROOT={sysroot}");
    Ok(())
}

fn main() -> ExitCode {
    if let Err(message) = configure() {
        eprintln!("crabinary-rustc-1-100 build error: {message}");
        return ExitCode::FAILURE;
    }
    ExitCode::SUCCESS
}
