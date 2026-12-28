//! Private output directories of a `ProductCode` attempt, and the staged
//! output list of a `done` line (S1 task 13, D51).

mod artifacts;
mod dep_info;
mod publish;

pub(super) use artifacts::discard_artifacts;

use std::collections::{BTreeMap, BTreeSet};
use std::ffi::{OsStr, OsString};
use std::fs;
use std::io;
use std::path::{Path, PathBuf};

#[cfg(test)]
use receipt::digest::Digest;

/// The role arguments with each output redirected below a private directory.
/// Dropping the value discards every output that `publish` did not move.
pub(super) struct Staging {
    pub(super) args: Vec<OsString>,
    tag: String,
    directories: BTreeMap<PathBuf, PathBuf>,
    capture: Option<dep_info::Capture>,
}

#[derive(Clone, Copy)]
enum Target {
    Directory,
    File,
}

fn joined(prefix: &str, value: &OsStr) -> OsString {
    let mut text = OsString::from(prefix);
    text.push(value);
    text
}

impl Staging {
    /// Keeps the gate's object evidence in the selected output directories.
    pub(super) fn forced(args: &[OsString]) -> io::Result<Staging> {
        let mut staging = Self::new(args)?;
        let end = options(&staging.args).len();
        staging.args.insert(end, OsString::from("-Csave-temps=yes"));
        Ok(staging)
    }

    /// Creates the private directories and rewrites the output arguments.
    pub(super) fn new(args: &[OsString]) -> io::Result<Staging> {
        let flags = options(args);
        let mut staging = Staging {
            args: Vec::with_capacity(args.len()),
            tag: format!(
                ".crabinary-private-{}",
                platform::process::current_process_id()
            ),
            directories: BTreeMap::new(),
            capture: dep_info::capture(flags)?,
        };
        let mut rest = flags.iter();
        while let Some(arg) = rest.next() {
            staging.push(arg, &mut rest)?;
        }
        if flag_text(flags, "-o").is_none() && flag_text(flags, "--out-dir").is_none() {
            let private = staging.private(Path::new(""), Target::Directory)?;
            staging.args.push(OsString::from("--out-dir"));
            staging.args.push(private);
        }
        if let Some(capture) = &staging.capture {
            capture.add_inventory(&mut staging.args);
        }
        staging.args.extend_from_slice(&args[flags.len()..]);
        Ok(staging)
    }

    fn push<'a>(
        &mut self,
        arg: &OsString,
        rest: &mut impl Iterator<Item = &'a OsString>,
    ) -> io::Result<()> {
        let text = arg.to_str().unwrap_or_default();
        if !matches!(text, "--out-dir" | "-o" | "--emit") {
            let rewritten = self.attached(text)?;
            self.args.push(rewritten.unwrap_or_else(|| arg.clone()));
            return Ok(());
        }
        self.args.push(arg.clone());
        let Some(value) = rest.next() else {
            return Ok(());
        };
        let value = self.redirect(text, value)?;
        self.args.push(value);
        Ok(())
    }

    fn attached(&mut self, text: &str) -> io::Result<Option<OsString>> {
        match [
            ("--out-dir=", "--out-dir"),
            ("--emit=", "--emit"),
            ("-o", "-o"),
        ]
        .into_iter()
        .find_map(|(prefix, flag)| self.attached_one(text, prefix, flag))
        {
            Some(result) => result.map(Some),
            None => Ok(None),
        }
    }

    fn attached_one(
        &mut self,
        text: &str,
        prefix: &str,
        flag: &str,
    ) -> Option<io::Result<OsString>> {
        let value = text.strip_prefix(prefix)?;
        Some(
            self.redirect(flag, OsStr::new(value))
                .map(|value| joined(prefix, &value)),
        )
    }

    fn redirect(&mut self, flag: &str, value: &OsStr) -> io::Result<OsString> {
        match flag {
            "--out-dir" => self.private(Path::new(value), Target::Directory),
            "-o" if value == "-" => Ok(value.to_owned()),
            "-o" => self.private(Path::new(value), Target::File),
            _ => self.emit(value),
        }
    }

    fn emit(&mut self, value: &OsStr) -> io::Result<OsString> {
        let Some(text) = value.to_str() else {
            return Ok(value.to_owned());
        };
        let mut entries = Vec::new();
        for entry in text.split(',') {
            entries.push(self.emit_entry(entry)?);
        }
        Ok(entries.join(",").into())
    }

    fn emit_entry(&mut self, entry: &str) -> io::Result<String> {
        if matches!(entry, "dep-info=-" | "dep-info")
            && let Some(capture) = &self.capture
            && capture.stdout
        {
            return Ok(format!("dep-info={}", capture.path.display()));
        }
        Ok(match entry.split_once('=') {
            Some((kind, path)) if path != "-" => {
                let path = self.private(Path::new(path), Target::File)?;
                format!("{kind}={}", path.to_string_lossy())
            }
            _ => entry.to_owned(),
        })
    }

    fn private(&mut self, path: &Path, target: Target) -> io::Result<OsString> {
        let (real, name) = match target {
            Target::Directory => (path, None),
            Target::File => (path.parent().unwrap_or(Path::new("")), path.file_name()),
        };
        let parent = if real.as_os_str().is_empty() {
            Path::new(".")
        } else {
            real
        };
        fs::create_dir_all(parent)?;
        let parent = parent.canonicalize()?;
        let key = parent.join(&self.tag);
        if let std::collections::btree_map::Entry::Vacant(entry) = self.directories.entry(key) {
            platform::fs::ContainedDirectory::create_new_private_child(&parent, &self.tag)?;
            entry.insert(parent);
        }
        let spelling = name
            .and_then(OsStr::to_str)
            .and_then(|name| path.to_str()?.strip_suffix(name))
            .map_or(real, Path::new);
        let mut redirected = spelling.join(&self.tag);
        if let Some(name) = name {
            redirected.push(name);
        }
        Ok(redirected.into_os_string())
    }
}

impl Drop for Staging {
    fn drop(&mut self) {
        for private in self.directories.keys() {
            remove_private(private);
        }
    }
}

fn remove_private(private: &Path) {
    if let Err(error) = fs::remove_dir_all(private)
        && error.kind() != io::ErrorKind::NotFound
    {
        eprintln!(
            "crab: StoreWriteFailed: store write failed at {}: check free space and write access",
            private.display()
        );
    }
}

fn options(args: &[OsString]) -> &[OsString] {
    let end = args
        .iter()
        .position(|arg| arg == "--")
        .unwrap_or(args.len());
    &args[..end]
}

fn flag_text<'a>(args: &'a [OsString], flag: &str) -> Option<&'a str> {
    let mut rest = args.iter().filter_map(|arg| arg.to_str());
    while let Some(text) = rest.next() {
        if text == flag {
            return rest.next();
        }
        if let Some(value) = text.strip_prefix(flag) {
            return Some(value.strip_prefix('=').unwrap_or(value));
        }
    }
    None
}

fn extra_filename(args: &[OsString]) -> &str {
    receipt::capability::lto::codegen_value(args, "extra-filename").unwrap_or_default()
}

fn emissions(args: &[OsString]) -> BTreeMap<&str, Option<&str>> {
    let mut outputs = BTreeMap::new();
    let mut rest = args.iter().filter_map(|arg| arg.to_str());
    while let Some(arg) = rest.next() {
        let value = if arg == "--emit" {
            rest.next()
        } else {
            arg.strip_prefix("--emit=")
        };
        let Some(value) = value else {
            continue;
        };
        for entry in value.split(',') {
            let (kind, path) = entry
                .split_once('=')
                .map_or((entry, None), |(kind, path)| (kind, Some(path)));
            outputs.insert(kind, path);
        }
    }
    outputs
}

fn named_outputs(args: &[OsString], found: &mut BTreeSet<PathBuf>) {
    let emitted = emissions(args).into_values().flatten();
    for path in flag_text(args, "-o").into_iter().chain(emitted) {
        if path != "-" && Path::new(path).is_file() {
            found.insert(PathBuf::from(path));
        }
    }
}

#[cfg(test)]
#[path = "../../tests/scratch/mod.rs"]
mod scratch;

#[cfg(test)]
mod tests;
