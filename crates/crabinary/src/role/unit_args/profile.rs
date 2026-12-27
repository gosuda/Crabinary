//! Profile vs. effective codegen flag extraction for S1 unit receipts (D19, D45, D51).

use std::ffi::OsString;
use std::path::Path;

use super::{codegen_options, links_artifact, step_codegen_arg};

/// Effective optimization level across all `rustc` arguments (including trailing `RUSTFLAGS`).
#[must_use]
fn unit_opt_level(args: &[OsString]) -> String {
    let mut level = String::from("0");
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "-O" {
            level = String::from("2");
        } else if let Some(opt) = step_codegen_arg(text, &mut iter)
            && let Some(val) = opt.strip_prefix("opt-level=")
        {
            val.clone_into(&mut level);
        }
    }
    level
}

/// Effective debuginfo setting across all `rustc` arguments (including trailing `RUSTFLAGS`).
#[must_use]
pub fn unit_debuginfo(args: &[OsString]) -> String {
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

/// Cargo-configured profile optimization level (before `-C metadata=`, preceding `RUSTFLAGS`).
#[must_use]
pub fn cargo_profile_opt_level(args: &[OsString]) -> String {
    unit_opt_level(profile_args_prefix(args))
}

/// Cargo-configured profile debuginfo setting (before `-C metadata=`, preceding `RUSTFLAGS`).
#[must_use]
pub fn cargo_profile_debuginfo(args: &[OsString]) -> String {
    unit_debuginfo(profile_args_prefix(args))
}

fn profile_args_prefix(args: &[OsString]) -> &[OsString] {
    let mut idx = 0;
    while idx < args.len() {
        if is_metadata_codegen_at(args, idx) {
            return &args[..idx];
        }
        idx += 1;
    }
    args
}

fn is_metadata_codegen_at(args: &[OsString], idx: usize) -> bool {
    let Some(text) = args[idx].to_str() else {
        return false;
    };
    if matches!(text, "-C" | "--codegen") {
        return args
            .get(idx + 1)
            .and_then(|val| val.to_str())
            .is_some_and(|val| val.starts_with("metadata="));
    }
    text.strip_prefix("--codegen=")
        .or_else(|| text.strip_prefix("-C"))
        .is_some_and(|rest| {
            !text.starts_with("--") && rest.trim_start_matches('=').starts_with("metadata=")
                || text.starts_with("--codegen=") && rest.starts_with("metadata=")
        })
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
pub fn asks_more_than_line_tables(debuginfo: &str) -> bool {
    matches!(debuginfo, "1" | "2")
}

/// Whether `--test` is active in `args`.
#[must_use]
pub fn is_test_harness(args: &[OsString]) -> bool {
    args.iter().any(|arg| arg.to_str() == Some("--test"))
}

/// Configured linker name (`-C linker=...` or `-fuse-ld=...`), or `"default"` (D3, D26).
#[must_use]
pub fn selected_linker(args: &[OsString]) -> String {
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

/// Lists prebuilt standard-library `.rlib` names in the pinned target sysroot when linking (D3, D9).
#[must_use]
pub fn linked_stdlib_rlibs(args: &[OsString], target: &str) -> Option<Vec<String>> {
    if !links_artifact(args) {
        return None;
    }
    let lib_dir = platform::artifact::target_library_dir(&platform::host::pin_directory(), target);
    let entries = std::fs::read_dir(lib_dir).ok()?;
    let mut rlibs: Vec<String> = entries
        .flatten()
        .filter_map(|entry| entry.file_name().into_string().ok())
        .filter(|name| {
            Path::new(name)
                .extension()
                .is_some_and(|ext| ext.eq_ignore_ascii_case("rlib"))
        })
        .collect();
    rlibs.sort();
    (!rlibs.is_empty()).then_some(rlibs)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{cargo_profile_debuginfo, cargo_profile_opt_level, unit_debuginfo, unit_opt_level};

    fn os_words(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    fn check_profile_prefix_distinguishes_cargo_profile_from_rustflags() {
        let args = os_words(&[
            "--crate-name",
            "sample",
            "-C",
            "embed-bitcode=no",
            "-C",
            "debuginfo=2",
            "-C",
            "metadata=abc123",
            "--out-dir",
            "/tmp/out",
            "-C",
            "opt-level=1",
            "-C",
            "debuginfo=0",
        ]);
        assert_eq!(cargo_profile_opt_level(&args), "0");
        assert_eq!(cargo_profile_debuginfo(&args), "2");
        assert_eq!(unit_opt_level(&args), "1");
        assert_eq!(unit_debuginfo(&args), "0");
    }

    #[test]
    fn profile_prefix_distinguishes_cargo_profile_from_rustflags() {
        check_profile_prefix_distinguishes_cargo_profile_from_rustflags();
    }
}
