//! Pin and compilation-target readiness probes.

use std::path::Path;

use crate::artifact::{
    DYNAMIC_LIBRARY_EXTENSION, executable_name, pinned_driver_prefix, target_dir,
    target_library_dir,
};

/// The component lines installed in one pin.
///
/// An unreadable component list is absent readiness evidence and returns an
/// empty vector.
#[must_use]
pub fn installed_components(pin: &Path) -> Vec<String> {
    std::fs::read_to_string(pin.join("lib").join("rustlib").join("components"))
        .map_or_default(|text| text.lines().map(str::to_owned).collect())
}

/// Whether the pinned compiler-driver dynamic library is present.
#[must_use]
pub fn pinned_driver_present(pin: &Path) -> bool {
    has_file(
        &pin.join("lib"),
        &pinned_driver_prefix(),
        DYNAMIC_LIBRARY_EXTENSION,
    )
}

/// Whether the target standard-library rlib of `compilation_target` is present.
#[must_use]
pub fn target_stdlib_present(pin: &Path, compilation_target: &str) -> bool {
    has_file(
        &target_library_dir(pin, compilation_target),
        "libstd-",
        ".rlib",
    )
}

/// Whether the host `rust-lld` executable is present.
///
/// `rust-lld` is a host executable. This probe does not decide whether it is
/// the linker that one compilation target needs.
#[must_use]
pub fn host_rust_lld_present(pin: &Path) -> bool {
    target_dir(pin, crate::host::HOST_TRIPLE)
        .join("bin")
        .join(executable_name("rust-lld"))
        .is_file()
}

fn has_file(directory: &Path, prefix: &str, suffix: &str) -> bool {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return false;
    };
    entries.flatten().any(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        name.starts_with(prefix) && name.ends_with(suffix) && entry.path().is_file()
    })
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use super::{
        host_rust_lld_present, installed_components, pinned_driver_present, target_stdlib_present,
    };
    use crate::artifact::{
        DYNAMIC_LIBRARY_EXTENSION, executable_name, pinned_driver_prefix, target_dir,
        target_library_dir,
    };

    #[test]
    fn component_probe_reads_exact_installed_lines() {
        check_component_probe_reads_exact_installed_lines();
    }

    fn check_component_probe_reads_exact_installed_lines() {
        let root = probe_root("components");
        let rustlib = root.join("lib").join("rustlib");
        std::fs::create_dir_all(&rustlib).unwrap();
        assert_eq!(installed_components(&root), Vec::<String>::new());
        std::fs::write(rustlib.join("components"), "rustc-host\nrust-std-target\n").unwrap();

        let found = installed_components(&root);

        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(found, ["rustc-host", "rust-std-target"]);
    }

    #[test]
    fn driver_probe_matches_the_host_dynamic_library_name() {
        check_driver_probe_matches_the_host_dynamic_library_name();
    }

    fn check_driver_probe_matches_the_host_dynamic_library_name() {
        let root = probe_root("driver");
        let lib = root.join("lib");
        std::fs::create_dir_all(&lib).unwrap();
        assert!(!pinned_driver_present(&root));
        std::fs::write(lib.join("rustc_driver-wrong"), b"wrong").unwrap();
        std::fs::write(
            lib.join(format!("{}wrong.rlib", pinned_driver_prefix())),
            b"wrong",
        )
        .unwrap();
        assert!(!pinned_driver_present(&root));
        let driver = format!(
            "{}hash{}",
            pinned_driver_prefix(),
            DYNAMIC_LIBRARY_EXTENSION
        );
        std::fs::write(lib.join(driver), b"driver").unwrap();

        let found = pinned_driver_present(&root);

        let _ = std::fs::remove_dir_all(&root);
        assert!(found);
    }

    #[test]
    fn target_standard_library_probe_uses_the_compilation_target() {
        check_target_standard_library_probe_uses_the_compilation_target();
    }

    fn check_target_standard_library_probe_uses_the_compilation_target() {
        let root = probe_root("target-std");
        let host = "x86_64-unknown-linux-gnu";
        let target = "aarch64-unknown-linux-gnu";
        std::fs::create_dir_all(target_library_dir(&root, host)).unwrap();
        std::fs::write(
            target_library_dir(&root, host).join("libstd-host.rlib"),
            b"std",
        )
        .unwrap();
        assert!(!target_stdlib_present(&root, target));
        std::fs::create_dir_all(target_library_dir(&root, target)).unwrap();
        std::fs::write(
            target_library_dir(&root, target).join("libstd-target.rlib"),
            b"std",
        )
        .unwrap();

        let found = target_stdlib_present(&root, target);

        let _ = std::fs::remove_dir_all(&root);
        assert!(found);
    }

    #[test]
    fn rust_lld_probe_uses_the_host_tool_layout() {
        check_rust_lld_probe_uses_the_host_tool_layout();
    }

    fn check_rust_lld_probe_uses_the_host_tool_layout() {
        let root = probe_root("host-lld");
        let foreign = "aarch64-unknown-linux-gnu";
        let foreign_bin = target_dir(&root, foreign).join("bin");
        std::fs::create_dir_all(&foreign_bin).unwrap();
        std::fs::write(foreign_bin.join(executable_name("rust-lld")), b"lld").unwrap();
        assert!(!host_rust_lld_present(&root));
        let host_bin = target_dir(&root, crate::host::HOST_TRIPLE).join("bin");
        std::fs::create_dir_all(&host_bin).unwrap();
        std::fs::write(host_bin.join(executable_name("rust-lld")), b"lld").unwrap();

        let found = host_rust_lld_present(&root);

        let _ = std::fs::remove_dir_all(&root);
        assert!(found);
    }

    fn probe_root(tag: &str) -> PathBuf {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        std::env::temp_dir().join(format!(
            "platform-probe-{tag}-{}-{nanos}",
            std::process::id()
        ))
    }
}
