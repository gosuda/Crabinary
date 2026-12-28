//! The command request digest (D51).

use std::ffi::OsString;
use std::io::{self, ErrorKind};
use std::path::{Component, Path, PathBuf};

use serde::{Deserialize, Serialize};

use crate::canonical;
use crate::digest::Digest;
use crate::keys::Pin;

/// The bytes a caller passes in place of a secret argument value.
pub const REDACTED: &str = "<redacted>";

/// The parts of one command request.
#[derive(Clone, Copy, Debug)]
pub struct CommandRequest<'a> {
    /// The command name.
    pub command: &'a str,
    /// The arguments after the command name, with `--`, secrets replaced by [`REDACTED`].
    pub args: &'a [OsString],
    /// The invocation working directory.
    pub cwd: &'a Path,
    /// The resolved workspace root.
    pub workspace: &'a Path,
    /// The resolved target directory.
    pub target_dir: &'a Path,
    /// The selected profile, or the empty string.
    pub profile: &'a str,
    /// The pin.
    pub pin: Pin,
}

#[derive(Serialize)]
struct Encoded<'a> {
    args: Vec<String>,
    command: &'a str,
    cwd: String,
    kind: &'static str,
    pin: Pin,
    profile: &'a str,
    target_dir: String,
    workspace: String,
}

/// The digest that names a command receipt.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
pub struct RequestDigest(Digest);

impl RequestDigest {
    /// Returns the digest of `request`. It reads the file system to canonicalize paths.
    ///
    /// # Errors
    ///
    /// A path cannot be canonicalized.
    pub fn of(request: &CommandRequest<'_>) -> io::Result<RequestDigest> {
        let args = request
            .args
            .iter()
            .map(|arg| hex(arg.as_encoded_bytes()))
            .collect();
        let encoded = Encoded {
            args,
            command: request.command,
            cwd: path_hex(request.cwd)?,
            kind: "command-request-v1",
            pin: request.pin,
            profile: request.profile,
            target_dir: path_hex(request.target_dir)?,
            workspace: path_hex(request.workspace)?,
        };
        let bytes = canonical::to_vec(&encoded).map_err(io::Error::other)?;
        Ok(RequestDigest(Digest::of(&bytes)))
    }

    /// The SHA-256 of the canonical request object (D51).
    #[must_use]
    pub fn digest(self) -> Digest {
        self.0
    }
}

fn hex(bytes: &[u8]) -> String {
    let mut out = String::with_capacity(bytes.len() * 2);
    for byte in bytes {
        use std::fmt::Write as _;
        let _ = write!(out, "{byte:02x}");
    }
    out
}

fn path_hex(path: &Path) -> io::Result<String> {
    Ok(hex(canonicalize(path)?.as_os_str().as_encoded_bytes()))
}

/// Canonicalizes the longest existing ancestor and appends the normalized suffix.
fn canonicalize(path: &Path) -> io::Result<PathBuf> {
    let absolute = std::path::absolute(path)?;
    for ancestor in absolute.ancestors() {
        match ancestor.canonicalize() {
            Ok(base) => return Ok(append(base, absolute.strip_prefix(ancestor))),
            Err(error) if is_missing(error.kind()) => {}
            Err(error) => return Err(error),
        }
    }
    Err(ErrorKind::NotFound.into())
}

fn is_missing(kind: ErrorKind) -> bool {
    matches!(kind, ErrorKind::NotFound | ErrorKind::NotADirectory)
}

fn append(mut base: PathBuf, suffix: Result<&Path, std::path::StripPrefixError>) -> PathBuf {
    for component in suffix.into_iter().flat_map(Path::components) {
        match component {
            Component::ParentDir => {
                base.pop();
            }
            other => base.push(other),
        }
    }
    base
}

#[cfg(test)]
mod tests;
