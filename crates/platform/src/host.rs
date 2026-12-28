//! Host identity and pinned-toolchain layout.

use std::ffi::OsStr;
use std::path::{Path, PathBuf};

/// The pinned Rust release of the product.
pub const PIN_VERSION: &str = "1.101.0";
/// The first line of the pinned compiler's verbose version.
pub const RUSTC_HEADER: &str = "rustc 1.101.0 (4fe83d837 2026-12-22)";
/// Full source revision of the pinned compiler.
pub const RUSTC_COMMIT: &str = "4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25";

#[cfg(all(target_os = "linux", target_env = "gnu", target_arch = "x86_64"))]
/// The host triple of this `crab` executable.
pub const HOST_TRIPLE: &str = "x86_64-unknown-linux-gnu";
#[cfg(all(target_os = "linux", target_env = "gnu", target_arch = "aarch64"))]
/// The host triple of this `crab` executable.
pub const HOST_TRIPLE: &str = "aarch64-unknown-linux-gnu";
#[cfg(all(target_os = "macos", target_arch = "x86_64"))]
/// The host triple of this `crab` executable.
pub const HOST_TRIPLE: &str = "x86_64-apple-darwin";
#[cfg(all(target_os = "macos", target_arch = "aarch64"))]
/// The host triple of this `crab` executable.
pub const HOST_TRIPLE: &str = "aarch64-apple-darwin";
#[cfg(all(target_os = "windows", target_env = "msvc", target_arch = "x86_64"))]
/// The host triple of this `crab` executable.
pub const HOST_TRIPLE: &str = "x86_64-pc-windows-msvc";
#[cfg(all(target_os = "windows", target_env = "msvc", target_arch = "aarch64"))]
/// The host triple of this `crab` executable.
pub const HOST_TRIPLE: &str = "aarch64-pc-windows-msvc";

#[cfg(not(any(
    all(target_os = "linux", target_env = "gnu", target_arch = "x86_64"),
    all(target_os = "linux", target_env = "gnu", target_arch = "aarch64"),
    all(target_os = "macos", target_arch = "x86_64"),
    all(target_os = "macos", target_arch = "aarch64"),
    all(target_os = "windows", target_env = "msvc", target_arch = "x86_64"),
    all(target_os = "windows", target_env = "msvc", target_arch = "aarch64")
)))]
compile_error!("crab has no qualified host triple for this compilation target");

/// The rustup toolchain directory name of the pin on this host.
#[must_use]
pub fn pinned_toolchain() -> String {
    format!("{PIN_VERSION}-{HOST_TRIPLE}")
}

/// The rustup home below `$RUSTUP_HOME`, else the user's `.rustup` directory.
///
/// Rustup preserves a nonempty absolute `RUSTUP_HOME`, resolves a nonempty
/// relative `RUSTUP_HOME` from the current working directory, and otherwise uses
/// `.rustup` inside the user home directory:
/// <https://github.com/rust-lang/cargo/blob/75508e48b607ef099c71f8d8dd618afd1841688a/crates/home/src/env.rs#L100-L113>
/// Pinned Rust 1.101.0 defines the user home as `HOME` or the user database on
/// Unix and `USERPROFILE` or `GetUserProfileDirectory` on Windows:
/// <https://doc.rust-lang.org/1.101.0/std/env/fn.home_dir.html>
///
/// The result is `None` when the host cannot supply the current directory needed
/// for a relative setting or cannot determine the user home.
#[must_use]
pub fn rustup_home() -> Option<PathBuf> {
    let cwd = crate::process::working_directory().ok();
    rustup_home_in(
        cwd.as_deref(),
        std::env::var_os("RUSTUP_HOME").as_deref(),
        std::env::home_dir().as_deref(),
    )
}

fn rustup_home_in(
    cwd: Option<&Path>,
    configured: Option<&OsStr>,
    home: Option<&Path>,
) -> Option<PathBuf> {
    match configured.filter(|configured| !configured.is_empty()) {
        Some(configured) => {
            let configured = PathBuf::from(configured);
            if configured.is_absolute() {
                Some(configured)
            } else {
                cwd.map(|cwd| cwd.join(configured))
            }
        }
        None => home.map(|home| home.join(".rustup")),
    }
}

/// The pin directory. When neither home variable is set, the relative
/// `.rustup` root preserves the bootstrap doctor behavior.
#[must_use]
pub fn pin_directory() -> PathBuf {
    pin_in(rustup_home().unwrap_or_else(|| PathBuf::from(".rustup")))
}

/// The pin directory below one rustup home.
#[must_use]
pub fn pin_in(rustup_home: impl AsRef<Path>) -> PathBuf {
    rustup_home
        .as_ref()
        .join("toolchains")
        .join(pinned_toolchain())
}

/// The components-file line of a host component. `rust-src` has no host suffix.
#[must_use]
pub fn component(name: &str) -> String {
    if name == "rust-src" {
        name.to_owned()
    } else {
        format!("{name}-{HOST_TRIPLE}")
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_host_triple_is_a_qualified_host_row() {
        check_the_host_triple_is_a_qualified_host_row();
    }

    fn check_the_host_triple_is_a_qualified_host_row() {
        let rows = [
            "x86_64-unknown-linux-gnu",
            "aarch64-unknown-linux-gnu",
            "x86_64-apple-darwin",
            "aarch64-apple-darwin",
            "x86_64-pc-windows-msvc",
            "aarch64-pc-windows-msvc",
        ];
        assert!(rows.contains(&HOST_TRIPLE));
    }

    #[test]
    fn the_pin_name_uses_the_host_tuple() {
        check_the_pin_name_uses_the_host_tuple();
    }

    fn check_the_pin_name_uses_the_host_tuple() {
        assert_eq!(pinned_toolchain(), format!("1.101.0-{HOST_TRIPLE}"));
    }

    #[test]
    fn pin_layout_is_below_toolchains() {
        check_pin_layout_is_below_toolchains();
    }

    fn check_pin_layout_is_below_toolchains() {
        assert_eq!(
            pin_in("/rustup"),
            Path::new("/rustup/toolchains").join(format!("1.101.0-{HOST_TRIPLE}"))
        );
    }

    #[test]
    fn rust_src_has_no_host_suffix() {
        check_rust_src_has_no_host_suffix();
    }

    fn check_rust_src_has_no_host_suffix() {
        assert_eq!(component("rust-src"), "rust-src");
        assert_eq!(component("rustc"), format!("rustc-{HOST_TRIPLE}"));
    }

    fn absolute() -> &'static Path {
        #[cfg(windows)]
        return Path::new("C:\\rustup-home");
        #[cfg(not(windows))]
        return Path::new("/rustup-home");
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
    fn absolute_rustup_home_is_preserved() {
        check_absolute_rustup_home_is_preserved();
    }

    fn check_absolute_rustup_home_is_preserved() {
        let found = rustup_home_in(Some(cwd()), Some(absolute().as_os_str()), Some(home()));
        assert_eq!(found.as_deref(), Some(absolute()));
    }

    #[test]
    fn relative_rustup_home_is_resolved_from_the_working_directory() {
        check_relative_rustup_home_is_resolved_from_the_working_directory();
    }

    fn check_relative_rustup_home_is_resolved_from_the_working_directory() {
        let found = rustup_home_in(
            Some(cwd()),
            Some(std::ffi::OsStr::new("store")),
            Some(home()),
        );
        assert_eq!(found, Some(cwd().join("store")));
    }

    #[test]
    fn relative_rustup_home_without_a_working_directory_is_unknown() {
        check_relative_rustup_home_without_a_working_directory_is_unknown();
    }

    fn check_relative_rustup_home_without_a_working_directory_is_unknown() {
        let found = rustup_home_in(None, Some(std::ffi::OsStr::new("store")), Some(home()));
        assert_eq!(found, None);
    }

    #[test]
    fn empty_rustup_home_falls_back_to_the_user_home() {
        check_empty_rustup_home_falls_back_to_the_user_home();
    }

    fn check_empty_rustup_home_falls_back_to_the_user_home() {
        let found = rustup_home_in(Some(cwd()), Some(std::ffi::OsStr::new("")), Some(home()));
        assert_eq!(found, Some(home().join(".rustup")));
    }

    #[test]
    fn missing_rustup_home_falls_back_to_the_user_home() {
        check_missing_rustup_home_falls_back_to_the_user_home();
    }

    fn check_missing_rustup_home_falls_back_to_the_user_home() {
        let found = rustup_home_in(Some(cwd()), None, Some(home()));
        assert_eq!(found, Some(home().join(".rustup")));
    }

    #[test]
    fn missing_rustup_home_without_a_user_home_is_unknown() {
        check_missing_rustup_home_without_a_user_home_is_unknown();
    }

    fn check_missing_rustup_home_without_a_user_home_is_unknown() {
        assert_eq!(rustup_home_in(Some(cwd()), None, None), None);
    }
}
