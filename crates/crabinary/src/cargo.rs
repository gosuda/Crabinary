//! Running the five S1 Cargo commands through the compiler role.

use std::ffi::{OsStr, OsString};

use receipt::grant::Grant;
use receipt::keys::Pin;

pub mod coordinate;
pub mod messages;
mod no_store;
mod request;
mod runner;
mod rustdoc_proxy;
mod verify;

pub(crate) const REMOVED_VARIABLES: [&str; 23] = [
    "CRABINARY_CAPTURE_BIN",
    "CRABINARY_CAPTURE_DIR",
    "CRABINARY_CAPTURE_MODE",
    "CRABINARY_CAPTURE_PATH_ENTRY",
    "CRABINARY_CAPTURE_RUNNER",
    "CRABINARY_CAPTURE_SOCKET",
    "CRABINARY_CAPTURE_TTY",
    "CRABINARY_ORIG_RUSTC",
    "CRABINARY_ORIG_RUSTDOC",
    "CRABINARY_RUSTDOC_DOCTEST",
    "CRABINARY_RUSTDOC_REAL",
    "CRABINARY_FORCE_LANE",
    "CRABINARY_PROFILE",
    "CRABINARY_RECEIPTS",
    "CRABINARY_REQUEST_POLICY",
    "CRABINARY_ROLE",
    "CRABINARY_STORE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_RESTART",
    "CRABINARY_ADAPTER_COPY",
    "CRABINARY_REPORT_FD",
    "CRABINARY_UNIT_KEY",
    "CRABINARY_NO_STORE_RUN",
];

pub(crate) use runner::{CAPTURE_INVOCATION, capture_runner};
pub(crate) use rustdoc_proxy::rustdoc_proxy;

/// Cargo's exact `CARGO_BUILD_TARGET` environment value.
///
/// Cargo's typed configuration lookup is case-sensitive even on Windows.
#[must_use]
pub fn cargo_build_target() -> Option<OsString> {
    cargo_build_target_in(std::env::vars_os())
}

fn cargo_build_target_in(
    mut entries: impl Iterator<Item = (OsString, OsString)>,
) -> Option<OsString> {
    entries
        .find(|(key, _)| key == "CARGO_BUILD_TARGET")
        .map(|(_, value)| value)
}

/// The compilation targets requested by Cargo's command line, environment,
/// or configuration. Explicit command-line targets win over every other source.
///
/// # Errors
///
/// Returns an error when Cargo configuration cannot be read or merged.
pub fn requested_compilation_targets(
    args: &[OsString],
    environment_target: Option<&OsStr>,
) -> std::io::Result<Vec<String>> {
    let cwd = platform::process::working_directory()?;
    let cargo_home = platform::artifact::cargo_home()?;
    requested_compilation_targets_in(args, environment_target, &cwd, &cargo_home)
}

fn requested_compilation_targets_in(
    args: &[OsString],
    environment_target: Option<&OsStr>,
    cwd: &std::path::Path,
    cargo_home: &std::path::Path,
) -> std::io::Result<Vec<String>> {
    let targets = explicit_compilation_targets(args);
    if !targets.is_empty() {
        return Ok(normalize_targets(targets));
    }
    crate::cargo_1_101::configured_targets(args, environment_target, cwd, cargo_home)
        .map(normalize_targets)
}

fn normalize_targets(targets: Vec<String>) -> Vec<String> {
    targets
        .into_iter()
        .map(|target| {
            if target == "host-tuple" {
                platform::host::HOST_TRIPLE.to_owned()
            } else {
                target
            }
        })
        .collect()
}

/// The explicitly requested compilation targets before `--`, in command-line order.
#[must_use]
fn explicit_compilation_targets(args: &[OsString]) -> Vec<String> {
    let mut targets = Vec::new();
    let scan_len = crate::cargo_1_101::cargo_option_scan_len(args);
    let mut index = 0;
    while index < scan_len {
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

/// Runs the requested Cargo command under the S1 coordinator (D21, D46, D51).
///
/// # Errors
///
/// Returns an I/O error if working directory or executable discovery fails.
pub fn run(
    pin: Pin,
    grants: &[Grant],
    targets: &[String],
    args: &[OsString],
) -> std::io::Result<u8> {
    coordinate::execute(pin, grants, targets, args)
}

#[cfg(test)]
mod tests {
    use std::ffi::OsString;

    pub(super) fn fixture_root() -> std::path::PathBuf {
        use std::sync::atomic::{AtomicUsize, Ordering};

        static NEXT: AtomicUsize = AtomicUsize::new(0);
        loop {
            let id = NEXT.fetch_add(1, Ordering::Relaxed);
            let root =
                std::env::temp_dir().join(format!("crabinary-cargo-{}-{id}", std::process::id()));
            match std::fs::create_dir(&root) {
                Ok(()) => return root,
                Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => (),
                Err(error) => panic!("cannot create Cargo fixture: {error}"),
            }
        }
    }

    fn words(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    fn isolated_targets(args: &[&str], environment: Option<&std::ffi::OsStr>) -> Vec<String> {
        isolated_targets_with_config(args, environment, None)
    }

    fn isolated_targets_with_config(
        args: &[&str],
        environment: Option<&std::ffi::OsStr>,
        config: Option<&str>,
    ) -> Vec<String> {
        let root = fixture_root();

        let cwd = root.join("cwd");
        let home = root.join("home");
        std::fs::create_dir_all(&cwd).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        if let Some(config) = config {
            let directory = cwd.join(".cargo");
            std::fs::create_dir_all(&directory).unwrap();
            std::fs::write(directory.join("config.toml"), config).unwrap();
        }
        let result =
            super::requested_compilation_targets_in(&words(args), environment, &cwd, &home)
                .unwrap();
        std::fs::remove_dir_all(&root).unwrap();
        result
    }

    #[test]
    fn command_line_targets_keep_their_order_before_double_dash() {
        check_command_line_targets_keep_their_order_before_double_dash();
    }

    fn check_command_line_targets_keep_their_order_before_double_dash() {
        assert_eq!(isolated_targets(&["build"], None), Vec::<String>::new());
        assert_eq!(
            isolated_targets(&["build", "--target", "aarch64-unknown-linux-gnu"], None),
            ["aarch64-unknown-linux-gnu".to_owned()]
        );
        assert_eq!(
            isolated_targets(
                &[
                    "build",
                    "--target=x86_64-unknown-linux-gnu",
                    "--target",
                    "aarch64-unknown-linux-gnu",
                ],
                None,
            ),
            [
                "x86_64-unknown-linux-gnu".to_owned(),
                "aarch64-unknown-linux-gnu".to_owned(),
            ]
        );
        assert_eq!(
            isolated_targets(
                &["run", "--", "--target", "aarch64-unknown-linux-gnu"],
                None
            ),
            Vec::<String>::new()
        );
        assert_eq!(
            isolated_targets(&["build", "--target", "host-tuple"], None),
            [platform::host::HOST_TRIPLE.to_owned()]
        );
        assert_eq!(
            isolated_targets(
                &["run", "input.txt", "--target", "aarch64-unknown-linux-gnu"],
                None,
            ),
            Vec::<String>::new()
        );
    }

    #[test]
    fn project_configuration_reaches_requested_compilation_targets() {
        check_project_configuration_reaches_requested_compilation_targets();
    }

    fn check_project_configuration_reaches_requested_compilation_targets() {
        assert_eq!(
            isolated_targets_with_config(
                &["build"],
                None,
                Some("[build]\ntarget = \"aarch64-unknown-linux-gnu\"\n"),
            ),
            ["aarch64-unknown-linux-gnu".to_owned()]
        );
    }

    #[test]
    fn the_environment_target_applies_only_without_a_command_line_target() {
        check_the_environment_target_applies_only_without_a_command_line_target();
    }

    fn check_the_environment_target_applies_only_without_a_command_line_target() {
        let environment = Some(std::ffi::OsStr::new("aarch64-unknown-linux-gnu"));
        assert_eq!(
            isolated_targets(&["build"], environment),
            ["aarch64-unknown-linux-gnu".to_owned()]
        );
        assert_eq!(
            isolated_targets(
                &["build", "--target", "x86_64-unknown-linux-gnu"],
                environment
            ),
            ["x86_64-unknown-linux-gnu".to_owned()]
        );
        assert_eq!(
            isolated_targets(
                &["run", "--", "--target", "x86_64-unknown-linux-gnu"],
                environment,
            ),
            ["aarch64-unknown-linux-gnu".to_owned()]
        );
    }

    #[test]
    fn cargo_build_target_lookup_is_exact_even_for_near_case_matches() {
        check_cargo_build_target_lookup_is_exact_even_for_near_case_matches();
    }

    fn check_cargo_build_target_lookup_is_exact_even_for_near_case_matches() {
        let entries = [
            (
                OsString::from("cargo_build_target"),
                OsString::from("riscv64gc-unknown-linux-gnu"),
            ),
            (
                OsString::from("CARGO_BUILD_TARGET"),
                OsString::from("aarch64-unknown-linux-gnu"),
            ),
        ];
        assert_eq!(
            super::cargo_build_target_in(entries.iter().cloned()),
            Some(OsString::from("aarch64-unknown-linux-gnu"))
        );
        assert_eq!(
            super::cargo_build_target_in(entries[..1].iter().cloned()),
            None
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
