use std::io;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Makes `root` the temporary directory visible to the child of `command`.
///
/// Unix uses `TMPDIR`: "On Unix, returns the value of the `TMPDIR` environment
/// variable if it is set." Windows is unsupported because `GetTempPath2`
/// returns `C:\Windows\SystemTemp` for a SYSTEM process "regardless of
/// environment variables" in pinned Rust 1.101.0:
/// <https://doc.rust-lang.org/1.101.0/std/env/fn.temp_dir.html#platform-specific-behavior>
///
/// # Errors
///
/// Returns `Unsupported` on a host with no complete environment override.
pub fn set_child_temporary_root(command: &mut Command, root: &Path) -> io::Result<()> {
    #[cfg(unix)]
    {
        command.env("TMPDIR", root);
        Ok(())
    }
    #[cfg(windows)]
    {
        let _ = (command, root);
        Err(io::Error::new(
            io::ErrorKind::Unsupported,
            "unsupported host operation",
        ))
    }
}

/// The absolute host directory below which callers create temporary descendants.
///
/// An absolute host temporary-directory setting is preserved. On Unix a
/// relative setting falls back to a fixed host root because a relative value
/// would resolve differently in a child with another working directory. Other
/// hosts resolve a relative value by their own path rules.
///
/// # Errors
///
/// Returns the host error when a relative non-Unix temporary directory cannot
/// be made absolute.
pub fn temporary_root() -> io::Result<PathBuf> {
    let base = std::env::temp_dir();
    if base.is_absolute() {
        return Ok(base);
    }
    #[cfg(unix)]
    {
        Ok(relative_temporary_root(&base))
    }
    #[cfg(not(unix))]
    {
        relative_temporary_root(&base)
    }
}

#[cfg(unix)]
fn relative_temporary_root(base: &Path) -> PathBuf {
    let _ = base;
    #[cfg(target_os = "android")]
    let root = "/data/local/tmp";
    #[cfg(not(target_os = "android"))]
    let root = "/tmp";
    PathBuf::from(root)
}

#[cfg(not(unix))]
fn relative_temporary_root(base: &Path) -> io::Result<PathBuf> {
    std::path::absolute(base)
}
