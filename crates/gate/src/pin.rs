pub(crate) mod identity;

use std::path::{Path, PathBuf};
use std::process::Command;

use receipt::digest::Digest;
use receipt::keys::Pin;

use crate::failure::Failure;

/// The directory of the pinned toolchain.
pub(crate) fn toolchain() -> Result<PathBuf, Failure> {
    let home =
        platform::host::rustup_home().ok_or_else(|| Failure::tool("rustup home is unavailable"))?;
    Ok(platform::host::pin_in(home))
}

/// The raw stdout of `<binary> -vV`.
pub(crate) fn version_output(binary: &Path) -> Result<Vec<u8>, Failure> {
    let output = Command::new(binary)
        .arg("-vV")
        .output()
        .map_err(|error| Failure::at(binary, error))?;
    if !output.status.success() {
        return Err(Failure::at(binary, output.status));
    }
    Ok(output.stdout)
}

/// The pin digest of D38: SHA-256 of the output of `PIN/bin/rustc -vV`.
pub(crate) fn current() -> Result<Pin, Failure> {
    let rustc = platform::artifact::toolchain_executable(&toolchain()?, "rustc");
    Ok(Pin::new(Digest::of(&version_output(&rustc)?)))
}
