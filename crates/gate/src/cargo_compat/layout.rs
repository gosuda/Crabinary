//! Cargo output-directory and compilation-target layout discovery.

#[cfg(test)]
use std::collections::BTreeSet;
use std::ffi::OsStr;
#[cfg(test)]
use std::ffi::OsString;
use std::io;
use std::path::{Path, PathBuf};
#[cfg(test)]
use std::process::Command;
#[cfg(test)]
use std::sync::OnceLock;

/// The Cargo `--target-dir`, optional `--target` triple, and profile output
/// directory name inferred from a built Cargo executable path.
#[cfg(test)]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct TargetLayout {
    pub(crate) target_dir: PathBuf,
    pub(crate) target: Option<OsString>,
    pub(crate) profile_dir: OsString,
}

/// The final artifact root (`<target-dir>[/<triple>]/<profile>`) of a built
/// Cargo executable, peeling `deps`, `examples`, or `build/<pkg>/<hash>/out`.
pub(crate) fn artifact_root_path(executable: &Path) -> io::Result<PathBuf> {
    let parent = executable
        .parent()
        .ok_or_else(|| io::Error::other("test executable has no directory"))?;
    if parent.file_name() == Some(OsStr::new("out"))
        && let Some(root) = build_unit_root(parent)
    {
        return Ok(root.to_path_buf());
    }
    if matches!(
        parent.file_name(),
        Some(name) if name == "deps" || name == "examples"
    ) {
        return parent
            .parent()
            .map(Path::to_path_buf)
            .ok_or_else(|| io::Error::other("test executable has no artifact root"));
    }
    Ok(parent.to_path_buf())
}

fn build_unit_root(out_dir: &Path) -> Option<&Path> {
    out_dir
        .parent()
        .and_then(Path::parent)
        .and_then(Path::parent)
        .filter(|build| build.file_name() == Some(OsStr::new("build")))
        .and_then(Path::parent)
}

#[cfg(test)]
const ARCH_PREFIXES: &[&str] = &[
    "aarch64",
    "arm",
    "arm64e",
    "armv7",
    "avr",
    "bpfeb",
    "bpfel",
    "csky",
    "hexagon",
    "i386",
    "i586",
    "i686",
    "loongarch64",
    "m68k",
    "mips",
    "mips64",
    "mips64el",
    "mipsel",
    "msp430",
    "nvptx64",
    "powerpc",
    "powerpc64",
    "powerpc64le",
    "riscv32",
    "riscv64",
    "s390x",
    "sparc",
    "sparc64",
    "sparcv9",
    "thumbv6m",
    "thumbv7em",
    "thumbv7m",
    "thumbv8m",
    "wasm32",
    "wasm64",
    "x86_64",
    "xtensa",
];

#[cfg(test)]
fn pinned_targets() -> &'static BTreeSet<String> {
    static TARGETS: OnceLock<BTreeSet<String>> = OnceLock::new();
    TARGETS.get_or_init(|| {
        let rustc =
            platform::artifact::toolchain_executable(&platform::host::pin_directory(), "rustc");
        let Ok(output) = Command::new(rustc)
            .args(["--print", "target-list"])
            .output()
        else {
            return BTreeSet::new();
        };
        if !output.status.success() {
            return BTreeSet::new();
        }
        String::from_utf8_lossy(&output.stdout)
            .lines()
            .map(str::trim)
            .filter(|line| !line.is_empty())
            .map(str::to_owned)
            .collect()
    })
}

#[cfg(test)]
fn valid_tuple_segment(segment: &str) -> bool {
    !segment.is_empty()
        && segment
            .bytes()
            .all(|byte| byte.is_ascii_alphanumeric() || matches!(byte, b'_' | b'.'))
}

#[cfg(test)]
fn looks_like_target_tuple(name: &str) -> bool {
    if pinned_targets().contains(name) {
        return true;
    }
    let parts: Vec<&str> = name.split('-').collect();
    parts.len() >= 3
        && parts.iter().copied().all(valid_tuple_segment)
        && ARCH_PREFIXES
            .iter()
            .any(|prefix| parts[0].starts_with(prefix))
}

#[cfg(test)]
fn is_target_subdir(parent: &Path, grand: &Path) -> bool {
    if parent.join("CACHEDIR.TAG").is_file() {
        return false;
    }
    if grand.join("CACHEDIR.TAG").is_file() {
        return true;
    }
    parent
        .file_name()
        .and_then(OsStr::to_str)
        .is_some_and(looks_like_target_tuple)
}

/// Resolves Cargo's `--target-dir`, optional `--target` triple, and profile
/// directory from a built executable path.
#[cfg(test)]
pub(crate) fn target_layout(executable: &Path) -> io::Result<TargetLayout> {
    let profile_path = artifact_root_path(executable)?;
    let profile_dir = profile_path
        .file_name()
        .ok_or_else(|| io::Error::other("missing Cargo profile directory"))?
        .to_os_string();
    let parent = profile_path
        .parent()
        .ok_or_else(|| io::Error::other("missing Cargo target parent directory"))?;
    if let Some(grand) = parent.parent()
        && is_target_subdir(parent, grand)
    {
        return Ok(TargetLayout {
            target_dir: grand.to_path_buf(),
            target: parent.file_name().map(OsStr::to_os_string),
            profile_dir,
        });
    }
    Ok(TargetLayout {
        target_dir: parent.to_path_buf(),
        target: None,
        profile_dir,
    })
}
