//! Pinned Cargo 1.101.0 subcommand option scanning for profile and runtime-execution flags.

use std::ffi::OsString;

const LONG_VALUE_FLAGS: [&str; 16] = [
    "--artifact-dir",
    "--bench",
    "--bin",
    "--color",
    "--config",
    "--example",
    "--exclude",
    "--features",
    "--jobs",
    "--manifest-path",
    "--message-format",
    "--package",
    "--profile",
    "--target",
    "--target-dir",
    "--test",
];

const SHORT_VALUE_FLAGS: [char; 5] = ['p', 'F', 'j', 'm', 'Z'];

/// Returns `true` when Cargo 1.101.0 enables release mode (`--release` or `-r`, including short clusters) before `--`.
#[must_use]
pub(crate) fn has_release_flag(command: &str, before_dash: &[OsString]) -> bool {
    if command == "bench" {
        return false;
    }
    let mut idx = 0;
    while idx < before_dash.len() {
        let Some(text) = before_dash[idx].to_str() else {
            idx += 1;
            continue;
        };
        if text == "--" {
            return false;
        }
        let (matched, step) = step_release_token(text);
        if matched {
            return true;
        }
        idx += step;
    }
    false
}

/// Returns `true` when Cargo 1.101.0 sees `--no-run` as an option (not a flag value) before `--`.
#[must_use]
pub(crate) fn has_no_run_flag(before_dash: &[OsString]) -> bool {
    let mut idx = 0;
    while idx < before_dash.len() {
        let Some(text) = before_dash[idx].to_str() else {
            idx += 1;
            continue;
        };
        if text == "--" {
            return false;
        }
        if text == "--no-run" {
            return true;
        }
        idx += option_step(text);
    }
    false
}

fn step_release_token(text: &str) -> (bool, usize) {
    if text == "--release" {
        return (true, 1);
    }
    if let Some(rest) = text.strip_prefix('-').filter(|_| !text.starts_with("--")) {
        let step = if short_consumes_next(rest) { 2 } else { 1 };
        return (short_has_release(rest), step);
    }
    (false, option_step(text))
}

fn option_step(text: &str) -> usize {
    if LONG_VALUE_FLAGS.contains(&text) {
        return 2;
    }
    if let Some(rest) = text.strip_prefix('-').filter(|_| !text.starts_with("--"))
        && short_consumes_next(rest)
    {
        return 2;
    }
    1
}

fn short_consumes_next(rest: &str) -> bool {
    for (pos, ch) in rest.char_indices() {
        if SHORT_VALUE_FLAGS.contains(&ch) {
            return pos + ch.len_utf8() == rest.len();
        }
    }
    false
}

fn short_has_release(rest: &str) -> bool {
    for ch in rest.chars() {
        if SHORT_VALUE_FLAGS.contains(&ch) {
            return false;
        }
        if ch == 'r' {
            return true;
        }
    }
    false
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{has_no_run_flag, has_release_flag};

    fn os_args(items: &[&str]) -> Vec<OsString> {
        items.iter().map(OsString::from).collect()
    }

    fn check_release_flag_handles_clusters_and_skips_values() {
        let accepted = [
            ("build", &["--release"][..]),
            ("build", &["-r"][..]),
            ("build", &["-qr"][..]),
            ("build", &["-rq"][..]),
            ("build", &["-p", "pkg", "-qr"][..]),
            ("build", &["-p=pkg", "-qr"][..]),
            ("build", &["-m", "Cargo.toml", "-qr"][..]),
            ("build", &["-j", "4", "-rq"][..]),
            ("build", &["-Z", "unstable-options", "-r"][..]),
            (
                "build",
                &["--target", "x86_64-unknown-linux-gnu", "-qr"][..],
            ),
            ("build", &["-rp", "pkg"][..]),
            ("check", &["-qr"][..]),
            ("run", &["-qr"][..]),
            ("test", &["-qr", "--no-run"][..]),
        ];
        for (cmd, args) in accepted {
            assert!(has_release_flag(cmd, &os_args(args)), "{cmd} {args:?}");
        }
        check_release_flag_rejections();
    }

    fn check_release_flag_rejections() {
        let rejected = [
            ("bench", &["-r"][..]),
            ("bench", &["--release"][..]),
            ("build", &["-pr"][..]),
            ("build", &["-qpr"][..]),
            ("build", &["-Fr"][..]),
            ("build", &["-jr"][..]),
            ("build", &["-mr"][..]),
            ("build", &["-qmr"][..]),
            ("build", &["-Zr"][..]),
            ("build", &["-p", "--release"][..]),
            ("build", &["-qp", "-r"][..]),
            ("build", &["--message-format", "-r"][..]),
            ("build", &["--bin", "-r"][..]),
            ("build", &["--", "-r"][..]),
        ];
        for (cmd, args) in rejected {
            assert!(!has_release_flag(cmd, &os_args(args)), "{cmd} {args:?}");
        }
    }

    fn check_no_run_flag_skips_option_values_and_double_dash() {
        assert!(has_no_run_flag(&os_args(&["--no-run", "-qr"])));
        assert!(has_no_run_flag(&os_args(&["-p", "pkg", "--no-run"])));
        assert!(!has_no_run_flag(&os_args(&["--bin", "--no-run"])));
        assert!(!has_no_run_flag(&os_args(&["--exclude", "--no-run"])));
        assert!(!has_no_run_flag(&os_args(&["-rp", "--no-run"])));
        assert!(!has_no_run_flag(&os_args(&["--", "--no-run"])));
    }

    #[test]
    fn release_flag_handles_clusters_and_skips_values() {
        check_release_flag_handles_clusters_and_skips_values();
    }

    #[test]
    fn no_run_flag_skips_option_values_and_double_dash() {
        check_no_run_flag_skips_option_values_and_double_dash();
    }
}
