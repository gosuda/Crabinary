//! Effective compiler codegen flag extraction for S1 unit receipts (D3, D19, D26).

use std::ffi::OsString;

use super::{codegen_options, step_codegen_arg};

/// Effective debuginfo setting across all compiler arguments (including trailing `RUSTFLAGS`).
#[must_use]
pub(crate) fn unit_debuginfo(args: &[OsString]) -> String {
    let mut debug = String::from("0");
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if let Some(updated) = step_debuginfo(text, &mut iter) {
            debug = updated;
        }
    }
    debug
}

fn step_debuginfo<'a>(text: &str, iter: &mut impl Iterator<Item = &'a OsString>) -> Option<String> {
    if text == "-g" {
        return Some(String::from("2"));
    }
    let opt = step_codegen_arg(text, iter)?;
    if opt == "debuginfo" {
        return Some(String::from("2"));
    }
    opt.strip_prefix("debuginfo=").map(normalize_debuginfo)
}

fn normalize_debuginfo(raw: &str) -> String {
    match raw {
        "0" | "none" | "false" | "no" | "n" | "off" => String::from("0"),
        "1" | "limited" => String::from("1"),
        "2" | "full" | "true" | "yes" | "y" | "on" | "" => String::from("2"),
        other => other.to_owned(),
    }
}

/// Whether requested debuginfo asks for more than line tables (D19).
#[must_use]
pub(crate) fn asks_more_than_line_tables(debuginfo: &str) -> bool {
    matches!(debuginfo, "1" | "2")
}

/// Configured linker name (`-C linker=...` or `-fuse-ld=...`), or `"default"` (D3, D26).
#[must_use]
pub(crate) fn selected_linker(args: &[OsString]) -> String {
    let mut linker = String::from("default");
    for opt in codegen_options(args) {
        if let Some(val) = opt
            .strip_prefix("linker=")
            .or_else(|| extract_fuse_ld(&opt))
        {
            val.clone_into(&mut linker);
        }
    }
    linker
}

fn extract_fuse_ld(opt: &str) -> Option<&str> {
    if let Some(arg) = opt.strip_prefix("link-arg=") {
        return arg.strip_prefix("-fuse-ld=");
    }
    let args = opt.strip_prefix("link-args=")?;
    args.split_whitespace()
        .filter_map(|word| word.strip_prefix("-fuse-ld="))
        .next_back()
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{asks_more_than_line_tables, unit_debuginfo};

    fn check_effective_unit_debuginfo_honors_trailing_overrides() {
        let args: Vec<OsString> = ["-C", "debuginfo=2", "-C", "debuginfo=line-tables-only"]
            .into_iter()
            .map(OsString::from)
            .collect();
        let effective = unit_debuginfo(&args);
        assert_eq!(effective, "line-tables-only");
        assert!(!asks_more_than_line_tables(&effective));
    }

    #[test]
    fn effective_unit_debuginfo_honors_trailing_overrides() {
        check_effective_unit_debuginfo_honors_trailing_overrides();
    }
}
