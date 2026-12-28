//! One-level `@file` expansion matching `arg_expand_all` of the pin.

use std::borrow::Cow;
use std::ffi::OsString;
use std::fs;
use std::io::Read as _;
use std::path::Path;

fn unstable(token: &str) -> bool {
    matches!(token, "-Z" | "-Zshell-argfiles")
}

fn read_regular(path: &Path) -> Option<String> {
    if !fs::metadata(path).ok()?.is_file() {
        return None;
    }
    let mut file = platform::fs::open_nonblocking_input(path).ok()?;
    if !file.metadata().ok()?.is_file() {
        return None;
    }
    let mut contents = String::new();
    file.read_to_string(&mut contents).ok()?;
    (!contents.contains('\0')).then_some(contents)
}

fn expand_into(out: &mut Vec<OsString>, arg: &OsString) -> Option<()> {
    let Some(path) = arg.to_str()?.strip_prefix('@') else {
        out.push(arg.clone());
        return Some(());
    };
    let contents = read_regular(Path::new(path))?;
    for line in contents.lines() {
        if line.starts_with('@') || unstable(line) {
            return None;
        }
        out.push(OsString::from(line));
    }
    Some(())
}

/// Expands each `@file` once, in place, including after `--`.
/// Anything that cannot be materialized without changing the driver's meaning keeps the raw argv.
pub(in crate::role) fn expand(args: &[OsString]) -> Cow<'_, [OsString]> {
    if !args
        .iter()
        .any(|arg| arg.as_encoded_bytes().starts_with(b"@"))
    {
        return Cow::Borrowed(args);
    }
    if args.iter().any(|arg| arg.to_str().is_none()) {
        return Cow::Borrowed(args);
    }
    if args.iter().filter_map(|arg| arg.to_str()).any(unstable) {
        return Cow::Borrowed(args);
    }
    let mut out = Vec::with_capacity(args.len());
    for arg in args {
        if expand_into(&mut out, arg).is_none() {
            return Cow::Borrowed(args);
        }
    }
    Cow::Owned(out)
}
