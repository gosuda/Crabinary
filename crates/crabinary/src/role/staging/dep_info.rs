//! The pin writes one empty rule per input, even for dependencies on stdout.
//! Keep a private inventory when there is no public dependency file to read.

use std::borrow::Cow;
use std::collections::BTreeMap;
use std::ffi::OsString;
use std::fs;
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use super::{Staging, emissions, extra_filename, flag_text, options};

pub(super) struct Capture {
    pub(super) path: PathBuf,
    pub(super) stdout: bool,
}

impl Drop for Capture {
    fn drop(&mut self) {
        if let Some(directory) = self.path.parent() {
            super::remove_private(directory);
        }
    }
}

impl Capture {
    pub(super) fn add_inventory(&self, args: &mut Vec<OsString>) {
        if self.stdout {
            return;
        }
        let link = match flag_text(args, "--emit") {
            None => "link,",
            Some(_) => "",
        };
        let path = self.path.display();
        args.push(format!("--emit={link}dep-info={path}").into());
    }
}

fn single_output<'a>(
    args: &'a [OsString],
    outputs: &BTreeMap<&str, Option<&str>>,
) -> Option<&'a str> {
    flag_text(args, "-o").filter(|_| outputs.values().filter(|path| path.is_none()).count() == 1)
}

/// Leave conflicting requests intact for the pin's multiple-stdout diagnostic.
fn another_stdout(args: &[OsString], outputs: &BTreeMap<&str, Option<&str>>) -> bool {
    let single = single_output(args, outputs);
    outputs
        .iter()
        .any(|(&kind, path)| kind != "dep-info" && path.or(single) == Some("-"))
}

pub(super) fn capture(args: &[OsString]) -> io::Result<Option<Capture>> {
    static NEXT: AtomicU64 = AtomicU64::new(0);
    let outputs = emissions(args);
    let stdout = match outputs.get("dep-info") {
        None => false,
        Some(path) if path.or_else(|| single_output(args, &outputs)) == Some("-") => true,
        Some(_) => return Ok(None),
    };
    if stdout && another_stdout(args, &outputs) {
        return Ok(None);
    }
    let pid = platform::process::current_process_id();
    let id = NEXT.fetch_add(1, Ordering::SeqCst);
    let temporary = platform::fs::temporary_root()?;
    let parent = match temporary.to_str() {
        Some(path) if !path.contains(',') => path,
        _ => "/tmp",
    };
    let name = format!(".crabinary-deps-{pid}-{id}");
    platform::fs::ContainedDirectory::create_new_private_child(Path::new(parent), &name)?;
    let directory = Path::new(parent).join(name);
    Ok(Some(Capture {
        path: directory.join("inputs"),
        stdout,
    }))
}

#[derive(Default)]
pub(super) struct Dependencies {
    text: String,
    stdout: bool,
}

impl Dependencies {
    /// The empty rules avoid tokenizing the prerequisite list. Only spaces
    /// are escaped in input paths; the output targets are unescaped.
    pub(super) fn sources(&self) -> impl Iterator<Item = Cow<'_, str>> {
        self.text.lines().filter_map(source)
    }

    pub(super) fn emit(self, stdout: &mut impl Write) -> Result<(), PathBuf> {
        if !self.stdout {
            return Ok(());
        }
        stdout
            .write_all(self.text.as_bytes())
            .and_then(|()| stdout.flush())
            .map_err(|_| PathBuf::from("-"))
    }
}

fn source(line: &str) -> Option<Cow<'_, str>> {
    let path = line.strip_suffix(':')?;
    if path.contains(": ") || path.starts_with("# env-dep:") {
        return None;
    }
    Some(if path.contains("\\ ") {
        Cow::Owned(path.replace("\\ ", " "))
    } else {
        Cow::Borrowed(path)
    })
}

pub(super) fn prepare(staging: &Staging) -> Result<Dependencies, PathBuf> {
    if let Some(capture) = &staging.capture {
        let path = &capture.path;
        let text = fs::read_to_string(path).map_err(|_| path.clone())?;
        return Ok(Dependencies {
            text: if capture.stdout {
                rebase(&text, &staging.tag, path.to_str())
            } else {
                text
            },
            stdout: capture.stdout,
        });
    }
    let path = public_file(options(&staging.args))?;
    let text = fs::read_to_string(&path).map_err(|_| path.clone())?;
    let rebased = rebase(&text, &staging.tag, None);
    if rebased.len() != text.len() {
        fs::write(&path, &rebased).map_err(|_| path)?;
    }
    Ok(Dependencies {
        text: rebased,
        stdout: false,
    })
}

fn public_file(args: &[OsString]) -> Result<PathBuf, PathBuf> {
    let outputs = emissions(args);
    let dep_info = outputs.get("dep-info").ok_or_else(|| PathBuf::from("-"))?;
    if let Some(path) = dep_info.or_else(|| single_output(args, &outputs)) {
        return Ok(PathBuf::from(path));
    }
    let (directory, stem) = match flag_text(args, "-o") {
        Some(path) => {
            let path = Path::new(path);
            (
                path.parent(),
                path.file_stem().and_then(|name| name.to_str()),
            )
        }
        None => (
            flag_text(args, "--out-dir").map(Path::new),
            flag_text(args, "--crate-name"),
        ),
    };
    let directory = directory.ok_or_else(|| PathBuf::from("."))?;
    let suffix = format!("{}.d", extra_filename(args));
    derived_file(directory, stem, &suffix, &outputs).map_err(|_| directory.to_owned())
}

/// Without an explicit crate name, rustc may take the stem from a crate
/// attribute. Only the unnamed dependency file gets this suffix in the
/// effective output directory; explicitly named outputs can use any suffix.
fn derived_file(
    directory: &Path,
    stem: Option<&str>,
    suffix: &str,
    outputs: &BTreeMap<&str, Option<&str>>,
) -> io::Result<PathBuf> {
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        let name = entry.file_name();
        let Some(base) = name.to_str().and_then(|name| name.strip_suffix(suffix)) else {
            continue;
        };
        if stem.is_some_and(|stem| stem != base) {
            continue;
        }
        let path = entry.path();
        if !explicit_output(&path, outputs)? {
            return Ok(path);
        }
    }
    Err(io::ErrorKind::NotFound.into())
}

fn explicit_output(path: &Path, outputs: &BTreeMap<&str, Option<&str>>) -> io::Result<bool> {
    for named in outputs.values().flatten().map(Path::new) {
        if named.file_name() == path.file_name() && named.canonicalize()? == path.canonicalize()? {
            return Ok(true);
        }
    }
    Ok(false)
}

fn rebase(text: &str, tag: &str, omit: Option<&str>) -> String {
    let mut rebased = String::with_capacity(text.len());
    let component = format!("{tag}{}", std::path::MAIN_SEPARATOR);
    let mut lines = text.split_inclusive('\n').peekable();
    while let Some(line) = lines.next() {
        let Some((target, _)) = line.rsplit_once(": ") else {
            rebased.push_str(line);
            continue;
        };
        if Some(target) == omit {
            lines.next_if_eq(&"\n");
            continue;
        }
        if let Some((prefix, _)) = target.rsplit_once(&component)
            && (prefix.is_empty() || prefix.ends_with(std::path::is_separator))
            && !line.starts_with("# env-dep:")
        {
            rebased.push_str(prefix);
            rebased.push_str(&line[prefix.len() + component.len()..]);
        } else {
            rebased.push_str(line);
        }
    }
    rebased
}
