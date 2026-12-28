//! Pinned Cargo 1.101.0 `cargo run` positional-argument scanning.

use std::ffi::OsString;

use super::cli_flags::cargo_option_step;

/// Returns the position of an explicit `--` in `cargo run` before its first positional program argument.
#[must_use]
pub(crate) fn run_double_dash_position(args: &[OsString]) -> Option<usize> {
    let mut idx = 0;
    while idx < args.len() {
        let text = args[idx].to_str()?;
        if text == "--" {
            return Some(idx);
        }
        if !text.starts_with('-') || text == "-" {
            return None;
        }
        idx = (idx + cargo_option_step(args, idx)).min(args.len());
    }
    None
}

/// Returns how many leading `cargo run` arguments Cargo parses as options.
#[must_use]
pub(crate) fn run_cargo_option_len(args: &[OsString]) -> usize {
    let mut idx = 0;
    while idx < args.len() {
        let Some(text) = args[idx].to_str() else {
            return idx;
        };
        if text == "--" || !text.starts_with('-') || text == "-" {
            return idx;
        }
        idx = (idx + cargo_option_step(args, idx)).min(args.len());
    }
    idx.min(args.len())
}

/// Number of leading argv entries Cargo may still parse as its own options,
/// including the subcommand itself.
#[must_use]
pub(crate) fn cargo_option_scan_len(args: &[OsString]) -> usize {
    let Some(command) = args.first().and_then(|arg| arg.to_str()) else {
        return 0;
    };
    if command == "run" {
        return (1 + args.get(1..).map_or(0, run_cargo_option_len)).min(args.len());
    }
    args.iter()
        .position(|arg| arg.to_str() == Some("--"))
        .unwrap_or(args.len())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::{cargo_option_scan_len, run_cargo_option_len, run_double_dash_position};

    fn os_args(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn run_scanner_stops_at_the_first_program_argument() {
        check_run_scanner_stops_at_the_first_program_argument();
    }

    fn check_run_scanner_stops_at_the_first_program_argument() {
        assert_eq!(
            run_cargo_option_len(&os_args(&["--release", "input.txt", "--help"])),
            1
        );
        assert_eq!(run_cargo_option_len(&os_args(&["--jobs"])), 1);
        assert_eq!(run_cargo_option_len(&os_args(&["-qm"])), 1);
        assert_eq!(cargo_option_scan_len(&os_args(&["run", "--jobs"])), 2);
        assert_eq!(
            run_double_dash_position(&os_args(&["--release", "input.txt", "--", "--help"])),
            None
        );
        assert_eq!(
            run_double_dash_position(&os_args(&["--release", "--", "input.txt"])),
            Some(1)
        );
    }
}
