//! Build scripts run at their recorded position, without a compiler descriptor.
//! Cargo's recorded interpretation is valid only for the same ordered directives
//! after substituting the candidate output directories.

use std::borrow::Cow;
use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};
use std::process::Command;

use super::{Files, Invocation, Lane, Outcome, OutcomeKind, RECORDING, outcome, run, scrub};
use crate::corpus::output::Build;
use crate::corpus::record::Launch;
use crate::failure::Failure;

#[derive(Default)]
pub(super) struct Outputs(Vec<(String, String)>);

fn text(path: &Path) -> Result<&str, Failure> {
    path.to_str()
        .ok_or_else(|| Failure::at(path, "non-UTF-8 Cargo output directory"))
}

impl Outputs {
    pub(super) fn record(&mut self, old: &Path, new: &Path) -> Result<(), Failure> {
        self.0.push((text(old)?.to_owned(), text(new)?.to_owned()));
        Ok(())
    }

    fn substitute<'a>(&self, original: &'a str) -> Cow<'a, str> {
        let mut value = Cow::Borrowed(original);
        for (old, new) in self.0.iter().filter(|(old, _)| original.contains(old)) {
            value = Cow::Owned(value.replace(old, new));
        }
        value
    }

    pub(super) fn redirect(&self, value: &OsStr) -> OsString {
        value.to_str().map_or_else(
            || value.to_owned(),
            |text| self.substitute(text).into_owned().into(),
        )
    }

    pub(super) fn redirect_arguments(&self, args: &mut [OsString]) {
        if self.0.is_empty() {
            return;
        }
        for arg in args {
            self.redirect_argument(arg);
        }
    }

    fn redirect_argument(&self, arg: &mut OsString) {
        if let Some(text) = arg.to_str()
            && let Cow::Owned(new) = self.substitute(text)
        {
            *arg = new.into();
        }
    }

    pub(super) fn redirect_tests(&self, build: &mut Build) {
        let values = build.scripts.iter_mut().flat_map(|script| {
            let env = script.env.iter_mut().map(|(_, value)| value);
            env.chain(&mut script.linked_paths)
        });
        for value in values {
            self.redirect_text(value);
        }
    }

    fn redirect_text(&self, value: &mut String) {
        if let Cow::Owned(new) = self.substitute(value) {
            *value = new;
        }
    }
}

fn directives(output: &[u8]) -> Result<impl Iterator<Item = &str>, Failure> {
    let mut found = Vec::new();
    for line in output.split(|byte| *byte == b'\n') {
        let line = line.strip_suffix(b"\r").unwrap_or(line);
        if line.starts_with(b"cargo:") {
            found.push(
                std::str::from_utf8(line)
                    .map_err(|error| Failure::tool(format!("build script directive: {error}")))?,
            );
        }
    }
    Ok(found.into_iter())
}

fn matching_directives(
    outputs: &Outputs,
    script: &Launch,
    own: &Path,
    actual: &[u8],
) -> Result<bool, Failure> {
    let previous = text(&script.out_dir)?;
    let replacement = text(own)?;
    let expected = directives(&script.stdout)?
        .map(|line| outputs.substitute(line).replace(previous, replacement));
    Ok(expected.eq(directives(actual)?))
}

pub(super) fn execute(
    files: &Files,
    invocation: &Invocation,
    script: &Launch,
    own: &Path,
) -> Result<Option<Outcome>, Failure> {
    let binary = files
        .replaced(&script.program)
        .ok_or_else(|| Failure::at(&script.program, "no replayed build script"))?;
    let mut command = Command::new(binary);
    let environment = files.environment(invocation)?;
    command
        .args(&invocation.args)
        .current_dir(&invocation.cwd)
        .env_clear()
        .envs(environment)
        .env("OUT_DIR", own);
    scrub(&mut command);
    for name in RECORDING {
        command.env_remove(name);
    }
    let output = run(&mut command, None)?;
    if !output.status.success() {
        let mut failed = outcome(
            output.status,
            Lane::ProductCode,
            "build script failed".into(),
        );
        if failed.kind == OutcomeKind::Fallback {
            failed.kind = OutcomeKind::Crash;
        }
        return Ok(Some(failed));
    }
    if !matching_directives(&files.scripts, script, own, &output.stdout)? {
        return Ok(Some(outcome(
            output.status,
            Lane::ProductCode,
            "build script directives differ".into(),
        )));
    }
    Ok(None)
}

pub(super) fn directory(root: &Path, index: usize) -> PathBuf {
    root.join("debug")
        .join(format!("script-{index}"))
        .join("out")
}
