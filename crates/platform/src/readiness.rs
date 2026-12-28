//! Pin and compilation-target readiness probes.

use std::ffi::OsStr;
use std::path::Path;
use std::process::Command;

use crate::artifact::{
    DYNAMIC_LIBRARY_EXTENSION, OBJECT_INSPECTOR, executable_name, pinned_driver_prefix, target_dir,
    target_library_dir, toolchain_executable,
};

/// The comparison state of the pinned compiler and its channel manifest.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PinVersionState {
    /// The compiler `rustc -vV` release matches the manifest `rustc` package.
    Matches,
    /// Both pieces of evidence exist and name different releases.
    Differs,
    /// The manifest or compiler evidence is absent or unreadable.
    Missing,
}

/// Whether the manifest and compiler identify the pinned release and compiler revision.
#[must_use]
pub fn pinned_rustc_version_state(pin: &Path) -> PinVersionState {
    let Some(expected) = manifest_rustc_version(pin) else {
        return PinVersionState::Missing;
    };
    let rustc = toolchain_executable(pin, "rustc");
    let Ok(output) = Command::new(rustc).arg("-vV").output() else {
        return PinVersionState::Missing;
    };
    let text = String::from_utf8_lossy(&output.stdout);
    let mut lines = text.lines();
    let Some(header) = lines
        .next()
        .filter(|line| output.status.success() && !line.is_empty())
    else {
        return PinVersionState::Missing;
    };
    let commit = lines.find_map(|line| line.strip_prefix("commit-hash: "));
    if header == crate::host::RUSTC_HEADER
        && header.strip_prefix("rustc ") == Some(expected.as_str())
        && commit == Some(crate::host::RUSTC_COMMIT)
    {
        PinVersionState::Matches
    } else {
        PinVersionState::Differs
    }
}

/// Line 1 of `tool --version` from the host executable search path.
#[must_use]
pub fn tool_version_line(tool: &str) -> Option<String> {
    let search_path = std::env::var_os("PATH")?;
    tool_version_line_in_path(tool, &search_path)
}

fn tool_version_line_in_path(tool: &str, search_path: &OsStr) -> Option<String> {
    let program = crate::artifact::executable_in_path(tool, search_path)?;
    successful_first_line(&program, "--version")
}

fn manifest_rustc_version(pin: &Path) -> Option<String> {
    let manifest =
        std::fs::read_to_string(pin.join("lib/rustlib/multirust-channel-manifest.toml")).ok()?;
    let (version, _) = manifest
        .lines()
        .skip_while(|line| *line != "[pkg.rustc]")
        .skip(1)
        .take_while(|line| !line.starts_with('['))
        .find_map(|line| line.strip_prefix("version = \""))
        .and_then(|rest| rest.split_once('"'))?;
    Some(version.to_owned())
}

fn successful_first_line(program: &Path, argument: impl AsRef<OsStr>) -> Option<String> {
    let output = Command::new(program).arg(argument).output().ok()?;
    let text = String::from_utf8_lossy(&output.stdout);
    let line = text.lines().next()?;
    (output.status.success() && !line.is_empty()).then(|| line.to_owned())
}

/// The component lines installed in one pin.
///
/// An unreadable component list is absent readiness evidence and returns an
/// empty vector.
#[must_use]
pub fn installed_components(pin: &Path) -> Vec<String> {
    std::fs::read_to_string(pin.join("lib").join("rustlib").join("components"))
        .map_or_default(|text| text.lines().map(str::to_owned).collect())
}

/// Host tools required on PATH for the native bootstrap.
pub const PATH_TOOLS: &[&str] = if cfg!(windows) {
    &[]
} else {
    &["cc", OBJECT_INSPECTOR]
};

/// Host tools that must report a version.
pub const VERSIONED_TOOLS: &[&str] = if cfg!(windows) {
    &["jq"]
} else {
    &["timeout", OBJECT_INSPECTOR, "jq"]
};

/// Object inspector used by the Windows adapter build.
#[must_use]
pub fn adapter_inspector(pin: &Path) -> Option<std::path::PathBuf> {
    cfg!(windows).then(|| {
        target_dir(pin, crate::host::HOST_TRIPLE)
            .join("bin")
            .join(executable_name("llvm-readobj"))
    })
}

/// Whether the pinned compiler-driver dynamic library is present.
#[must_use]
pub fn pinned_driver_present(pin: &Path) -> bool {
    pinned_driver(pin).is_some()
}

/// The compiler driver installed beside rustc on Windows or in lib on Unix.
#[must_use]
pub fn pinned_driver(pin: &Path) -> Option<std::path::PathBuf> {
    let directory = if cfg!(windows) { "bin" } else { "lib" };
    matching_file(
        &pin.join(directory),
        &pinned_driver_prefix(),
        DYNAMIC_LIBRARY_EXTENSION,
    )
}

/// Whether the target standard-library rlib of `compilation_target` is present.
#[must_use]
pub fn target_stdlib_present(pin: &Path, compilation_target: &str) -> bool {
    matching_file(
        &target_library_dir(pin, compilation_target),
        "libstd-",
        ".rlib",
    )
    .is_some()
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

fn matching_file(directory: &Path, prefix: &str, suffix: &str) -> Option<std::path::PathBuf> {
    let entries = std::fs::read_dir(directory).ok()?;
    entries.flatten().find_map(|entry| {
        let name = entry.file_name();
        let name = name.to_string_lossy();
        (name.starts_with(prefix) && name.ends_with(suffix) && entry.path().is_file())
            .then(|| entry.path())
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
        #[cfg(windows)]
        let lib = root.join("bin");
        #[cfg(unix)]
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
        #[cfg(windows)]
        {
            std::fs::create_dir_all(root.join("lib")).unwrap();
            std::fs::write(root.join("lib").join(&driver), b"misplaced").unwrap();
            assert!(!pinned_driver_present(&root));
        }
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

    #[cfg(unix)]
    #[test]
    fn pin_version_probe_requires_manifest_and_compiler_agreement() {
        check_pin_version_probe_requires_manifest_and_compiler_agreement();
    }

    #[cfg(unix)]
    fn check_pin_version_probe_requires_manifest_and_compiler_agreement() {
        use super::{PinVersionState, pinned_rustc_version_state};

        let root = probe_root("pin-version");
        let bin = root.join("bin");
        let rustlib = root.join("lib").join("rustlib");
        std::fs::create_dir_all(&bin).unwrap();
        std::fs::create_dir_all(&rustlib).unwrap();
        assert_eq!(pinned_rustc_version_state(&root), PinVersionState::Missing);
        std::fs::write(
            rustlib.join("multirust-channel-manifest.toml"),
            "[pkg.cargo]\nversion = \"9.9.9\"\n[pkg.rustc]\nversion = \"1.101.0 (4fe83d837 2026-12-22)\"\n",
        )
        .unwrap();
        write_executable(
            &bin.join(crate::artifact::executable_name("rustc")),
            "#!/bin/sh\n[ \"$1\" = -vV ] || exit 42\nprintf '%s\\n' 'rustc 1.2.4 (abcdef123 2026-01-01)'\n",
        );
        assert_eq!(pinned_rustc_version_state(&root), PinVersionState::Differs);
        write_executable(
            &bin.join(crate::artifact::executable_name("rustc")),
            "#!/bin/sh\n[ \"$1\" = -vV ] || exit 42\nprintf '%s\\n' 'rustc 1.101.0 (4fe83d837 2026-12-22)'\nprintf '%s\\n' 'commit-hash: 4fe83d837d4fb63f0c49e9bf5c74ea07cb8ced25'\nprintf '%s\\n' 'host: x86_64-unknown-linux-gnu'\n",
        );

        let found = pinned_rustc_version_state(&root);

        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(found, PinVersionState::Matches);
    }

    #[cfg(unix)]
    #[test]
    fn tool_version_probe_requires_success_and_a_nonempty_first_line() {
        check_tool_version_probe_requires_success_and_a_nonempty_first_line();
    }

    #[cfg(unix)]
    fn check_tool_version_probe_requires_success_and_a_nonempty_first_line() {
        use super::tool_version_line_in_path;

        let root = probe_root("tool-version");
        std::fs::create_dir_all(&root).unwrap();
        let probe = || tool_version_line_in_path("probe", root.as_os_str());
        assert_eq!(probe(), None);
        write_executable(
            &root.join("probe"),
            "#!/bin/sh\n[ \"$1\" = --version ] || exit 42\nprintf '%s\\n' 'probe 9.9'\nexit 1\n",
        );
        assert_eq!(probe(), None);
        write_executable(
            &root.join("probe"),
            "#!/bin/sh\n[ \"$1\" = --version ] || exit 42\nprintf '\\nsecond\\n'\n",
        );
        assert_eq!(probe(), None);
        write_executable(
            &root.join("probe"),
            "#!/bin/sh\n[ \"$1\" = --version ] || exit 42\nprintf '%s\\n' 'probe 1.0'\nprintf '%s\\n' 'ignored second line'\n",
        );

        let found = probe();

        let _ = std::fs::remove_dir_all(&root);
        assert_eq!(found.as_deref(), Some("probe 1.0"));
    }

    #[cfg(unix)]
    fn write_executable(path: &std::path::Path, text: &str) {
        use std::os::unix::fs::PermissionsExt as _;

        std::fs::write(path, text).unwrap();
        let mut permissions = std::fs::metadata(path).unwrap().permissions();
        permissions.set_mode(0o755);
        std::fs::set_permissions(path, permissions).unwrap();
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
