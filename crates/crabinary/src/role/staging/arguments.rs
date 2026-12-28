//! Values of one compiler flag, taken from actual options only.

use std::ffi::{OsStr, OsString};

use super::takes_separate_value;

fn attached_value<'a>(text: &'a str, flag: &str) -> Option<&'a str> {
    let value = text.strip_prefix(flag)?;
    if let Some(value) = value.strip_prefix('=') {
        Some(value)
    } else if flag.starts_with("--") {
        None
    } else {
        (!value.is_empty()).then_some(value)
    }
}

fn next_value<'a>(rest: &mut std::slice::Iter<'a, OsString>, flag: &'a str) -> Option<&'a OsStr> {
    while let Some(arg) = rest.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == flag {
            return rest.next().map(OsString::as_os_str);
        }
        if let Some(value) = attached_value(text, flag) {
            return Some(OsStr::new(value));
        }
        if takes_separate_value(text) {
            rest.next();
        }
    }
    None
}

pub(super) fn flag_values<'a>(
    args: &'a [OsString],
    flag: &'a str,
) -> impl Iterator<Item = &'a OsStr> + 'a {
    let mut rest = super::options(args).iter();
    std::iter::from_fn(move || next_value(&mut rest, flag))
}
