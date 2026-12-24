use std::path::PathBuf;
use std::process::Command;

use receipt::digest::Digest;
use receipt::keys::Pin;

use crate::failure::Failure;

/// The directory of the pinned toolchain.
pub(crate) fn toolchain() -> Result<PathBuf, Failure> {
    let home = platform::host::rustup_home()
        .ok_or_else(|| Failure::tool("neither RUSTUP_HOME nor HOME is set"))?;
    Ok(platform::host::pin_in(home))
}

/// The pin digest of D38: SHA-256 of the output of `PIN/bin/rustc -vV`.
pub(crate) fn current() -> Result<Pin, Failure> {
    let rustc = toolchain()?
        .join("bin")
        .join(platform::artifact::executable_name("rustc"));
    let output = Command::new(&rustc)
        .arg("-vV")
        .output()
        .map_err(|error| Failure::at(&rustc, error))?;
    if !output.status.success() {
        return Err(Failure::at(&rustc, output.status));
    }
    Ok(Pin::new(Digest::of(&output.stdout)))
}
