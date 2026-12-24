//! Host identity and pinned-toolchain layout.

use std::path::{Path, PathBuf};

/// The pinned Rust release of the product.
pub const PIN_VERSION: &str = "1.100.1";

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

/// The rustup home below `$RUSTUP_HOME`, else `$HOME/.rustup`.
#[must_use]
pub fn rustup_home() -> Option<PathBuf> {
    if let Some(value) = std::env::var_os("RUSTUP_HOME").filter(|value| !value.is_empty()) {
        return Some(PathBuf::from(value));
    }
    std::env::var_os("HOME")
        .filter(|value| !value.is_empty())
        .map(|home| PathBuf::from(home).join(".rustup"))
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
        assert_eq!(pinned_toolchain(), format!("1.100.1-{HOST_TRIPLE}"));
    }

    #[test]
    fn pin_layout_is_below_toolchains() {
        check_pin_layout_is_below_toolchains();
    }

    fn check_pin_layout_is_below_toolchains() {
        assert_eq!(
            pin_in("/rustup"),
            Path::new("/rustup/toolchains").join(format!("1.100.1-{HOST_TRIPLE}"))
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
}
