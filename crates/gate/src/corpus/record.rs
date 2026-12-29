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

const RECORDER: &str = include_str!("../cargo_compat/record.sh");

pub(super) struct Launch {
    pub(super) program: PathBuf,
    pub(super) out_dir: PathBuf,
    pub(super) stdout: Vec<u8>,
}

/// A compiler or build-script invocation, without the program name.
pub(super) struct Invocation {
    pub(super) script: Option<Launch>,
    pub(super) args: Vec<OsString>,
    pub(super) env: Vec<(OsString, OsString)>,
    pub(super) cwd: PathBuf,
}

/// Whether a unit with these arguments generates code.
pub(super) fn emits_code(args: &[OsString]) -> bool {
    args.iter()
        .filter_map(|arg| arg.to_str()?.strip_prefix("--emit="))
        .flat_map(|list| list.split(','))
        .map(|entry| entry.split('=').next().unwrap_or_default())
        .any(|kind| !matches!(kind, "metadata" | "dep-info"))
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

fn recorded_script(
    directory: &Path,
    env: &[(OsString, OsString)],
) -> Result<Option<Launch>, Failure> {
    let path = directory.join("launch");
    if !path
        .try_exists()
        .map_err(|error| Failure::at(&path, error))?
    {
        return Ok(None);
    }
    let out_dir = env
        .iter()
        .find(|(key, _)| key == "OUT_DIR")
        .map(|(_, value)| PathBuf::from(value))
        .ok_or_else(|| Failure::at(directory, "build script without OUT_DIR"))?;
    Ok(Some(Launch {
        program: PathBuf::from(word(&read(&path)?)?),
        out_dir,
        stdout: read(&directory.join("stdout"))?,
    }))
}

fn invocation(directory: &Path) -> Result<Invocation, Failure> {
    let args = read(&directory.join("args"))?;
    let env = read(&directory.join("env"))?;
    let mut cwd = read(&directory.join("cwd"))?;
    cwd.pop_if(|byte| *byte == b'\n');
    let env = split(&env).map(pair).collect::<Result<Vec<_>, _>>()?;
    let script = recorded_script(directory, &env)?;
    Ok(Invocation {
        script,
        args: split(&args).skip(1).map(word).collect::<Result<_, _>>()?,
        env,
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

/// The compiler and build-script invocations recorded below `directory`, in start order.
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
    Ok(parsed
        .into_iter()
        .filter(|item| item.script.is_some() || compiles(item))
        .collect())
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::fs::PermissionsExt as _;
    use std::process::Command;

    use super::{RECORD_DIR, install};
    use crate::fixture::Scratch;

    #[cfg(unix)]
    #[test]
    fn inherited_stdout_is_drained_before_a_script_recording_is_published() {
        check_inherited_stdout_is_drained_before_a_script_recording_is_published();
    }

    #[cfg(unix)]
    fn check_inherited_stdout_is_drained_before_a_script_recording_is_published() {
        let scratch = Scratch::new();
        let records = scratch.path().join("records");
        let compiler = records.join("compiler");
        std::fs::create_dir_all(&compiler).unwrap();
        scratch.write(
            "records/compiler/original",
            "#!/bin/sh\nsh -c 'sleep 0.25; echo cargo:rustc-cfg=selected' &\nexit 0\n",
        );
        let original = compiler.join("original");
        let mut mode = std::fs::metadata(&original).unwrap().permissions();
        mode.set_mode(0o700);
        std::fs::set_permissions(&original, mode).unwrap();
        std::fs::write(compiler.join("program"), "wrapper").unwrap();
        let recorder = scratch.path().join("record.sh");
        install(&recorder).unwrap();

        let output = Command::new(&recorder)
            .args(["--build-script", "compiler", "wrapper"])
            .env(RECORD_DIR, &records)
            .env("OUT_DIR", scratch.path().join("out"))
            .current_dir(scratch.path())
            .output()
            .unwrap();

        assert!(output.status.success());
        assert_eq!(output.stdout, b"cargo:rustc-cfg=selected\n");
        let record = std::fs::read_dir(&records)
            .unwrap()
            .map(|entry| entry.unwrap().path())
            .find(|path| path.join("launch").exists())
            .unwrap();
        assert_eq!(
            std::fs::read(record.join("stdout")).unwrap(),
            b"cargo:rustc-cfg=selected\n"
        );
    }
}
