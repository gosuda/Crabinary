//! Running the five S1 Cargo commands through the compiler role.

use std::ffi::{OsStr, OsString};
use std::process::Command;

const REMOVED_VARIABLES: [&str; 6] = [
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_RESTART",
    "CRABINARY_ADAPTER_COPY",
    "CRABINARY_REPORT_FD",
    "CRABINARY_REQUEST_POLICY",
];

/// The compilation targets requested by Cargo's command line or
/// `CARGO_BUILD_TARGET` environment variable. The command line wins.
#[must_use]
pub fn requested_compilation_targets(
    args: &[OsString],
    environment_target: Option<&OsStr>,
) -> Vec<String> {
    let targets = explicit_compilation_targets(args);
    if !targets.is_empty() {
        return targets;
    }
    environment_target
        .map(|target| target.to_string_lossy().into_owned())
        .into_iter()
        .collect()
}

/// The explicitly requested compilation targets before `--`, in command-line order.
#[must_use]
fn explicit_compilation_targets(args: &[OsString]) -> Vec<String> {
    let mut targets = Vec::new();
    let mut index = 0;
    while index < args.len() {
        let word = args[index].to_str();
        if word == Some("--") {
            break;
        }
        if word == Some("--target") {
            targets.extend(
                args.get(index + 1)
                    .and_then(|value| value.to_str())
                    .map(str::to_owned),
            );
            index += 2;
            continue;
        }
        if let Some(value) = word.and_then(|word| word.strip_prefix("--target=")) {
            targets.push(value.to_owned());
        }
        index += 1;
    }
    targets
}

/// Whether `target` is one compilation-target row of the D61 matrix.
#[must_use]
pub fn matrix_row(target: &str) -> bool {
    matches!(
        target,
        "i686-pc-windows-msvc"
            | "x86_64-pc-windows-msvc"
            | "aarch64-pc-windows-msvc"
            | "x86_64-apple-darwin"
            | "aarch64-apple-darwin"
            | "i686-unknown-linux-gnu"
            | "x86_64-unknown-linux-gnu"
            | "armv7-unknown-linux-gnueabihf"
            | "aarch64-unknown-linux-gnu"
            | "i686-linux-android"
            | "x86_64-linux-android"
            | "armv7-linux-androideabi"
            | "aarch64-linux-android"
            | "x86_64-apple-ios"
            | "aarch64-apple-ios"
            | "aarch64-apple-ios-sim"
            | "wasm32-unknown-unknown"
            | "wasm32-unknown-emscripten"
            | "wasm32-wasip1"
            | "wasm32-wasip1-threads"
            | "wasm32-wasip2"
            | "wasm32-wasip3"
    )
}

/// Runs the requested Cargo command with `crab` as `RUSTC`.
/// The D51 policy snapshot is set when computable.
pub fn run(args: &[OsString], policy: Option<&str>) -> std::io::Result<u8> {
    let crab = platform::process::current_executable()?;
    let cargo = std::env::var_os("CARGO").unwrap_or_else(|| "cargo".into());
    let mut child = Command::new(cargo);
    child.args(args);
    child.env("RUSTC", &crab);
    child.env("CRABINARY_ROLE", "compiler");
    child.env("CARGO_CACHE_RUSTC_INFO", "0");
    for name in REMOVED_VARIABLES {
        child.env_remove(name);
    }
    if let Some(policy) = policy {
        child.env("CRABINARY_REQUEST_POLICY", policy);
    }
    let status = child.status()?;
    Ok(u8::try_from(status.code().unwrap_or(101)).unwrap_or(101))
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    use super::requested_compilation_targets;

    fn words(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn command_line_targets_keep_their_order_before_double_dash() {
        check_command_line_targets_keep_their_order_before_double_dash();
    }

    fn check_command_line_targets_keep_their_order_before_double_dash() {
        assert_eq!(
            requested_compilation_targets(&words(&["build"]), None),
            Vec::<String>::new()
        );
        assert_eq!(
            requested_compilation_targets(
                &words(&["build", "--target", "aarch64-unknown-linux-gnu"]),
                None,
            ),
            ["aarch64-unknown-linux-gnu".to_owned()]
        );
        assert_eq!(
            requested_compilation_targets(
                &words(&[
                    "build",
                    "--target=x86_64-unknown-linux-gnu",
                    "--target",
                    "aarch64-unknown-linux-gnu",
                ]),
                None,
            ),
            [
                "x86_64-unknown-linux-gnu".to_owned(),
                "aarch64-unknown-linux-gnu".to_owned(),
            ]
        );
        assert_eq!(
            requested_compilation_targets(
                &words(&["run", "--", "--target", "aarch64-unknown-linux-gnu"]),
                None,
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn the_environment_target_applies_only_without_a_command_line_target() {
        check_the_environment_target_applies_only_without_a_command_line_target();
    }

    fn check_the_environment_target_applies_only_without_a_command_line_target() {
        let environment = Some(std::ffi::OsStr::new("aarch64-unknown-linux-gnu"));
        assert_eq!(
            requested_compilation_targets(&words(&["build"]), environment),
            ["aarch64-unknown-linux-gnu".to_owned()]
        );
        assert_eq!(
            requested_compilation_targets(
                &words(&["build", "--target", "x86_64-unknown-linux-gnu"]),
                environment,
            ),
            ["x86_64-unknown-linux-gnu".to_owned()]
        );
        assert_eq!(
            requested_compilation_targets(
                &words(&["run", "--", "--target", "x86_64-unknown-linux-gnu"]),
                environment,
            ),
            ["aarch64-unknown-linux-gnu".to_owned()]
        );
        assert_eq!(
            requested_compilation_targets(&words(&["build"]), Some(std::ffi::OsStr::new(""))),
            [String::new()]
        );
    }

    #[test]
    fn target_matrix_admits_the_d61_rows_and_refuses_near_neighbors() {
        check_target_matrix_admits_the_d61_rows_and_refuses_near_neighbors();
    }

    fn check_target_matrix_admits_the_d61_rows_and_refuses_near_neighbors() {
        for row in [
            "i686-pc-windows-msvc",
            "x86_64-pc-windows-msvc",
            "aarch64-pc-windows-msvc",
            "x86_64-apple-darwin",
            "aarch64-apple-darwin",
            "i686-unknown-linux-gnu",
            "x86_64-unknown-linux-gnu",
            "armv7-unknown-linux-gnueabihf",
            "aarch64-unknown-linux-gnu",
            "i686-linux-android",
            "x86_64-linux-android",
            "armv7-linux-androideabi",
            "aarch64-linux-android",
            "x86_64-apple-ios",
            "aarch64-apple-ios",
            "aarch64-apple-ios-sim",
            "wasm32-unknown-unknown",
            "wasm32-unknown-emscripten",
            "wasm32-wasip1",
            "wasm32-wasip1-threads",
            "wasm32-wasip2",
            "wasm32-wasip3",
        ] {
            assert!(super::matrix_row(row), "{row}");
        }
        for foreign in [
            "riscv64gc-unknown-linux-gnu",
            "x86_64-unknown-linux-musl",
            "aarch64-pc-windows-gnullvm",
            "wasm64-unknown-unknown",
            "i686-apple-darwin",
            "armv7s-apple-ios",
            "aarch64-apple-ios-macabi",
        ] {
            assert!(!super::matrix_row(foreign), "{foreign}");
        }
    }
}
