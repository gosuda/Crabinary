use std::path::PathBuf;
use std::process::Command;

use receipt::digest::Digest;
use receipt::keys::Pin;

use crate::failure::Failure;

const TOOLCHAIN: &str = "toolchains/1.100.1-x86_64-unknown-linux-gnu";

/// The directory of the pinned toolchain.
pub(crate) fn toolchain() -> Result<PathBuf, Failure> {
    let home = match std::env::var_os("RUSTUP_HOME") {
        Some(home) => PathBuf::from(home),
        None => std::env::var_os("HOME")
            .map(|home| PathBuf::from(home).join(".rustup"))
            .ok_or_else(|| Failure::tool("neither RUSTUP_HOME nor HOME is set"))?,
    };
    Ok(home.join(TOOLCHAIN))
}

/// The pin digest of D38: SHA-256 of the output of `PIN/bin/rustc -vV`.
pub(crate) fn current() -> Result<Pin, Failure> {
    let rustc = toolchain()?.join("bin/rustc");
    let output = Command::new(&rustc)
        .arg("-vV")
        .output()
        .map_err(|error| Failure::at(&rustc, error))?;
    if !output.status.success() {
        return Err(Failure::at(&rustc, output.status));
    }
    Ok(Pin::new(Digest::of(&output.stdout)))
}
