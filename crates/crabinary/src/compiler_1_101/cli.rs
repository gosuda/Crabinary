//! Pinned Rust 1.101.0 and `rustdoc` 1.101.0 CLI query classification and doctest runtool rewriting.

use std::ffi::OsString;
use std::path::Path;

/// Returns `true` when `args` triggers a non-compiling `rustc` 1.101.0 query rather than emitting unit outputs.
#[must_use]
pub(crate) fn is_query_invocation(args: &[OsString]) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "--" {
            break;
        }
        if query_flag(text, &mut iter) {
            return true;
        }
    }
    false
}

fn query_flag<'a>(text: &str, rest: &mut impl Iterator<Item = &'a OsString>) -> bool {
    if is_immediate_query_flag(text) {
        return true;
    }
    if text == "--print" {
        return next_print_is_non_compiling(rest);
    }
    if super::takes_separate_value(text) {
        let _ = rest.next();
        return false;
    }
    text.strip_prefix("--print=")
        .is_some_and(|spec| !is_compiling_print_spec(spec))
}

fn is_immediate_query_flag(text: &str) -> bool {
    matches!(
        text,
        "-V" | "--version" | "-vV" | "-h" | "--help" | "--explain"
    ) || text.starts_with("--explain=")
}

fn next_print_is_non_compiling<'a>(iter: &mut impl Iterator<Item = &'a OsString>) -> bool {
    let Some(spec) = iter.next().and_then(|val| val.to_str()) else {
        return true;
    };
    !is_compiling_print_spec(spec)
}

fn is_compiling_print_spec(spec: &str) -> bool {
    match spec.split_once('=') {
        Some((kind, path)) => !path.is_empty() && is_compiling_print_kind(kind),
        None => is_compiling_print_kind(spec),
    }
}

fn is_compiling_print_kind(kind: &str) -> bool {
    matches!(kind, "link-args" | "native-static-libs")
}

/// Returns `true` when `args` carries `rustdoc` 1.101.0 doctest flags under Cargo's compiler environment.
#[must_use]
pub(crate) fn is_rustdoc_invocation(args: &[OsString]) -> bool {
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if is_rustdoc_only_flag(text) {
            return true;
        }
        if rustdoc_non_marker_flag_takes_value(text) {
            let _ = iter.next();
        }
    }
    false
}

fn is_rustdoc_only_flag(text: &str) -> bool {
    matches!(
        text,
        "--test-run-directory"
            | "--test-args"
            | "--test-runtool"
            | "--test-runtool-arg"
            | "--test-builder"
            | "--test-builder-wrapper"
    ) || text.starts_with("--test-run-directory=")
        || text.starts_with("--test-args=")
        || text.starts_with("--test-runtool=")
        || text.starts_with("--test-runtool-arg=")
        || text.starts_with("--test-builder=")
        || text.starts_with("--test-builder-wrapper=")
}

/// Appends `rustdoc` 1.101.0 `--test-runtool` and `--test-runtool-arg` flags for doctest invocations
/// that do not already configure a runtool.
#[must_use]
pub(crate) fn rewrite_rustdoc_args(
    args: &[OsString],
    runtool: Option<(&Path, &[OsString])>,
) -> Vec<OsString> {
    let mut out = args.to_vec();
    let Some((program, tool_args)) = runtool else {
        return out;
    };
    let (is_doctest, has_runtool) = scan_rustdoc_doctest_flags(args);
    if !is_doctest || has_runtool {
        return out;
    }
    out.push(OsString::from("--test-runtool"));
    out.push(program.as_os_str().to_os_string());
    for item in tool_args {
        out.push(OsString::from("--test-runtool-arg"));
        out.push(item.clone());
    }
    out
}

fn scan_rustdoc_doctest_flags(args: &[OsString]) -> (bool, bool) {
    let mut is_doctest = false;
    let mut has_runtool = false;
    let mut iter = args.iter();
    while let Some(arg) = iter.next() {
        let Some(text) = arg.to_str() else {
            continue;
        };
        if text == "--test" {
            is_doctest = true;
        } else if text == "--test-runtool" || text.starts_with("--test-runtool=") {
            has_runtool = true;
        }
        if rustdoc_flag_takes_value(text) {
            let _ = iter.next();
        }
    }
    (is_doctest, has_runtool)
}

fn rustdoc_flag_takes_value(flag: &str) -> bool {
    rustdoc_non_marker_flag_takes_value(flag)
        || matches!(
            flag,
            "--test-run-directory"
                | "--test-args"
                | "--test-runtool"
                | "--test-runtool-arg"
                | "--test-builder"
                | "--test-builder-wrapper"
        )
}

fn rustdoc_non_marker_flag_takes_value(flag: &str) -> bool {
    matches!(
        flag,
        "--crate-name"
            | "--crate-type"
            | "--edition"
            | "--out-dir"
            | "-o"
            | "-C"
            | "--codegen"
            | "-L"
            | "--extern"
            | "--cfg"
            | "--check-cfg"
            | "--target"
            | "--sysroot"
            | "--error-format"
            | "--json"
            | "--color"
            | "--cap-lints"
            | "-A"
            | "-W"
            | "-D"
            | "-F"
    )
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;
    use std::path::Path;

    use super::{is_query_invocation, is_rustdoc_invocation, rewrite_rustdoc_args};

    fn os(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn check_compiling_vs_non_compiling_print_queries() {
        assert!(is_query_invocation(&os(&["-vV"])));
        assert!(is_query_invocation(&os(&["--print=file-names"])));
        assert!(is_query_invocation(&os(&["--print", "cfg"])));
        assert!(is_query_invocation(&os(&["--print"])));
        assert!(is_query_invocation(&os(&[
            "--print=file-names",
            "--print=link-args"
        ])));
        assert!(!is_query_invocation(&os(&[
            "src/main.rs",
            "--print=link-args"
        ])));
        assert!(!is_query_invocation(&os(&[
            "src/main.rs",
            "--print",
            "link-args"
        ])));
        assert!(!is_query_invocation(&os(&[
            "src/main.rs",
            "--print=link-args=/tmp/la.txt"
        ])));
        assert!(!is_query_invocation(&os(&[
            "src/lib.rs",
            "--print=native-static-libs"
        ])));
    }

    #[test]
    fn compiling_vs_non_compiling_print_queries() {
        check_compiling_vs_non_compiling_print_queries();
    }

    fn check_rustdoc_detection_and_runtool_rewriting() {
        let doc_args = os(&[
            "--test",
            "src/lib.rs",
            "--test-run-directory",
            "/ws",
            "--test-args",
            "--test-runtool",
        ]);
        assert!(is_rustdoc_invocation(&doc_args));
        assert!(!is_rustdoc_invocation(&os(&["--test", "src/lib.rs"])));
        let tool_args = os(&["__crabinary_capture_runner", "/tmp/cap", "pipe"]);
        let rewritten = rewrite_rustdoc_args(&doc_args, Some((Path::new("/bin/crab"), &tool_args)));
        assert!(rewritten.contains(&OsString::from("--test-runtool")));
        assert!(rewritten.contains(&OsString::from("/bin/crab")));
        let preset = os(&["--test", "src/lib.rs", "--test-runtool", "/bin/existing"]);
        assert_eq!(
            rewrite_rustdoc_args(&preset, Some((Path::new("/bin/crab"), &tool_args))),
            preset
        );
    }

    #[test]
    fn rustdoc_detection_and_runtool_rewriting() {
        check_rustdoc_detection_and_runtool_rewriting();
    }
}
