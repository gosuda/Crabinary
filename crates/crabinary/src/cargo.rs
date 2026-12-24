//! Running the five S1 Cargo commands through the compiler role.

use std::ffi::OsString;
use std::process::Command;

const REMOVED_VARIABLES: [&str; 6] = [
    "CRABINARY_FORCE_LANE",
    "CRABINARY_CANDIDATE_FD",
    "CRABINARY_RESTART",
    "CRABINARY_ADAPTER_COPY",
    "CRABINARY_REPORT_FD",
    "CRABINARY_REQUEST_POLICY",
];

/// The explicitly requested compilation target, if one appears before `--`.
#[must_use]
pub fn explicit_compilation_target(args: &[OsString]) -> Option<String> {
    let mut target = None;
    let mut index = 0;
    while index < args.len() {
        let word = args[index].to_str();
        if word == Some("--") {
            break;
        }
        if word == Some("--target") {
            target = args.get(index + 1).and_then(|value| value.to_str());
            index += 2;
            continue;
        }
        if let Some(value) = word.and_then(|word| word.strip_prefix("--target=")) {
            target = Some(value);
        }
        index += 1;
    }
    target.map(str::to_owned)
}

/// Runs the requested Cargo command with `crab` as `RUSTC`.
/// The D51 policy snapshot is set when computable.
pub fn run(args: &[OsString], policy: Option<&str>) -> std::io::Result<u8> {
    let crab = std::env::current_exe()?;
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

    use super::explicit_compilation_target;

    fn words(words: &[&str]) -> Vec<OsString> {
        words.iter().map(OsString::from).collect()
    }

    #[test]
    fn explicit_compilation_target_is_the_last_target_before_double_dash() {
        check_explicit_compilation_target_is_the_last_target_before_double_dash();
    }

    fn check_explicit_compilation_target_is_the_last_target_before_double_dash() {
        assert_eq!(explicit_compilation_target(&words(&["build"])), None);
        assert_eq!(
            explicit_compilation_target(&words(&[
                "build",
                "--target",
                "aarch64-unknown-linux-gnu"
            ])),
            Some("aarch64-unknown-linux-gnu".to_owned())
        );
        assert_eq!(
            explicit_compilation_target(&words(&[
                "build",
                "--target=x86_64-unknown-linux-gnu",
                "--target",
                "aarch64-unknown-linux-gnu",
            ])),
            Some("aarch64-unknown-linux-gnu".to_owned())
        );
        assert_eq!(
            explicit_compilation_target(&words(&[
                "run",
                "--",
                "--target",
                "aarch64-unknown-linux-gnu",
            ])),
            None
        );
    }
}
