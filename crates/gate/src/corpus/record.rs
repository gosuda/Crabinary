//! The compiler invocations of one reference-only pinned Cargo run (D51).
//!
//! Pinned Cargo starts the recorder as `RUSTC_WRAPPER`. The recorder stores
//! the arguments, environment and working directory of each invocation in its
//! own directory below `GATE_RECORD_DIR`, then runs the compiler.

use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use crate::failure::{Failure, read};
use crate::generate::process::run;

/// The variable that names the directory of the records.
pub(super) const RECORD_DIR: &str = "GATE_RECORD_DIR";

const RECORDER: &str = r#"#!/bin/sh
set -eu
directory=$(mktemp -d "$GATE_RECORD_DIR/$(date +%s%N)-XXXXXX")
printf '%s\0' "$@" >"$directory/args"
env -0 >"$directory/env"
pwd -P >"$directory/cwd"
exec "$@"
"#;

/// One compile invocation of Cargo, without the compiler path.
pub(super) struct Invocation {
    pub(super) args: Vec<OsString>,
    pub(super) env: Vec<(OsString, OsString)>,
    pub(super) cwd: PathBuf,
}

impl Invocation {
    /// The value of the first argument that follows `flag`.
    pub(super) fn value(&self, flag: &str) -> Option<&OsStr> {
        let position = self.args.iter().position(|arg| arg == flag)?;
        self.args.get(position + 1).map(OsString::as_os_str)
    }

    /// The value of the environment variable `key`.
    pub(super) fn env_value(&self, key: &str) -> Option<&OsStr> {
        self.env
            .iter()
            .find(|(name, _)| name == key)
            .map(|(_, value)| value.as_os_str())
    }
}

/// Writes the executable `content` to a temporary sibling of `path` and renames
/// it into place. A child process writes, so that no thread of this process
/// holds a write descriptor of the file when another thread starts it.
pub(crate) fn write_script(path: &Path, content: &str) -> Result<(), Failure> {
    let mut command = Command::new("sh");
    command
        .args([
            "-c",
            "cat >\"$1.tmp\" && chmod 700 \"$1.tmp\" && mv \"$1.tmp\" \"$1\"",
            "sh",
        ])
        .arg(path);
    let output = run(&mut command, Some(content.as_bytes()))?;
    if !output.status.success() {
        return Err(Failure::at(path, output.status));
    }
    Ok(())
}

/// Installs the recorder at `path`.
pub(super) fn install(path: &Path) -> Result<(), Failure> {
    write_script(path, RECORDER)
}

fn split(bytes: &[u8]) -> impl Iterator<Item = &[u8]> {
    bytes
        .strip_suffix(b"\0")
        .into_iter()
        .flat_map(|text| text.split(|byte| *byte == 0))
}

/// The recorder writes native shell words, including non-UTF-8 path bytes.
fn word(bytes: &[u8]) -> Result<OsString, Failure> {
    platform::fs::decode_path(bytes)
        .map(PathBuf::into_os_string)
        .ok_or_else(|| Failure::tool("invalid recorded shell word"))
}

fn pair(entry: &[u8]) -> Result<(OsString, OsString), Failure> {
    let split = entry.iter().position(|byte| *byte == b'=');
    let (name, value) = split.map_or((entry, &[][..]), |at| (&entry[..at], &entry[at + 1..]));
    Ok((word(name)?, word(value)?))
}

/// Splits Cargo's ASCII `name=` prefix from the native path of an option.
pub(super) fn path_option(value: &OsStr) -> Option<(&str, PathBuf)> {
    let bytes = value.as_encoded_bytes();
    let at = bytes.iter().position(|byte| *byte == b'=')? + 1;
    let name = std::str::from_utf8(&bytes[..at]).ok()?;
    Some((name, platform::fs::decode_path(&bytes[at..])?))
}

fn invocation(directory: &Path) -> Result<Invocation, Failure> {
    let args = read(&directory.join("args"))?;
    let env = read(&directory.join("env"))?;
    let mut cwd = read(&directory.join("cwd"))?;
    cwd.pop_if(|byte| *byte == b'\n');
    Ok(Invocation {
        args: split(&args).skip(1).map(word).collect::<Result<_, _>>()?,
        env: split(&env).map(pair).collect::<Result<_, _>>()?,
        cwd: PathBuf::from(word(&cwd)?),
    })
}

/// Whether Cargo compiles a unit with this invocation: a build script probe has
/// no `CARGO_CRATE_NAME`, and a query prints instead of compiling.
fn compiles(found: &Invocation) -> bool {
    let unit = found.env.iter().any(|(name, _)| name == "CARGO_CRATE_NAME");
    let query = found.args.iter().any(|arg| {
        arg.to_str()
            .is_some_and(|arg| arg == "-vV" || arg.starts_with("--print"))
    });
    unit && !query && found.value("--crate-name").is_some()
}

/// The compile invocations recorded below `directory`, in start order.
pub(super) fn invocations(directory: &Path) -> Result<Vec<Invocation>, Failure> {
    let mut found = std::fs::read_dir(directory)
        .and_then(|entries| {
            entries
                .map(|entry| entry.map(|entry| entry.path()))
                .collect::<Result<Vec<_>, _>>()
        })
        .map_err(|error| Failure::at(directory, error))?;
    found.sort_unstable();
    let parsed = found
        .iter()
        .map(|path| invocation(path))
        .collect::<Result<Vec<_>, _>>()?;
    Ok(parsed.into_iter().filter(compiles).collect())
}
