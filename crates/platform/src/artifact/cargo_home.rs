use std::ffi::OsStr;
use std::io;
use std::path::{Path, PathBuf};

/// The storage directory Cargo uses on this host.
///
/// Cargo preserves a nonempty absolute `CARGO_HOME`, resolves a nonempty
/// relative `CARGO_HOME` from the current working directory, and otherwise uses
/// `.cargo` inside the user home directory:
/// <https://github.com/rust-lang/cargo/blob/75508e48b607ef099c71f8d8dd618afd1841688a/crates/home/src/env.rs#L67-L80>
/// Pinned Rust 1.101.0 defines the user home as `HOME` or the user database on
/// Unix and `USERPROFILE` or `GetUserProfileDirectory` on Windows:
/// <https://doc.rust-lang.org/1.101.0/std/env/fn.home_dir.html>
///
/// # Errors
///
/// Returns an error when the current directory or user home cannot be determined.
pub fn cargo_home() -> io::Result<PathBuf> {
    let cwd = crate::process::working_directory()?;
    cargo_home_in(
        &cwd,
        std::env::var_os("CARGO_HOME").as_deref(),
        std::env::home_dir().as_deref(),
    )
}

fn cargo_home_in(
    cwd: &Path,
    configured: Option<&OsStr>,
    home: Option<&Path>,
) -> io::Result<PathBuf> {
    match configured.filter(|configured| !configured.is_empty()) {
        Some(configured) => {
            let configured = PathBuf::from(configured);
            if configured.is_absolute() {
                Ok(configured)
            } else {
                Ok(cwd.join(configured))
            }
        }
        None => home
            .map(|home| home.join(".cargo"))
            .ok_or_else(|| io::Error::other("could not find cargo home dir")),
    }
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::Path;

    use super::cargo_home_in;

    fn absolute() -> &'static Path {
        #[cfg(windows)]
        return Path::new("C:\\cargo-home");
        #[cfg(not(windows))]
        return Path::new("/cargo-home");
    }

    fn cwd() -> &'static Path {
        #[cfg(windows)]
        return Path::new("C:\\work");
        #[cfg(not(windows))]
        return Path::new("/work");
    }

    fn home() -> &'static Path {
        #[cfg(windows)]
        return Path::new("C:\\Users\\test");
        #[cfg(not(windows))]
        return Path::new("/home/test");
    }

    #[test]
    fn absolute_cargo_home_is_preserved() {
        check_absolute_cargo_home_is_preserved();
    }

    fn check_absolute_cargo_home_is_preserved() {
        let found = cargo_home_in(cwd(), Some(absolute().as_os_str()), Some(home())).unwrap();
        assert_eq!(found, absolute());
    }

    #[test]
    fn relative_cargo_home_is_resolved_from_the_working_directory() {
        check_relative_cargo_home_is_resolved_from_the_working_directory();
    }

    fn check_relative_cargo_home_is_resolved_from_the_working_directory() {
        let found = cargo_home_in(cwd(), Some(OsStr::new("store")), Some(home())).unwrap();
        assert_eq!(found, cwd().join("store"));
    }

    #[test]
    fn empty_cargo_home_falls_back_to_the_user_home() {
        check_empty_cargo_home_falls_back_to_the_user_home();
    }

    fn check_empty_cargo_home_falls_back_to_the_user_home() {
        let found = cargo_home_in(cwd(), Some(OsStr::new("")), Some(home())).unwrap();
        assert_eq!(found, home().join(".cargo"));
    }

    #[test]
    fn missing_cargo_home_falls_back_to_the_user_home() {
        check_missing_cargo_home_falls_back_to_the_user_home();
    }

    fn check_missing_cargo_home_falls_back_to_the_user_home() {
        let found = cargo_home_in(cwd(), None, Some(home())).unwrap();
        assert_eq!(found, home().join(".cargo"));
    }

    #[test]
    fn missing_cargo_home_without_a_user_home_is_an_error() {
        check_missing_cargo_home_without_a_user_home_is_an_error();
    }

    fn check_missing_cargo_home_without_a_user_home_is_an_error() {
        assert!(cargo_home_in(cwd(), None, None).is_err());
    }
}
