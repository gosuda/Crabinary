//! The host revocation-authority directory rule.

use std::ffi::OsStr;
use std::fs::File;
use std::io;
use std::path::{Path, PathBuf};

/// Host filesystem operations for the shared revocation ledger (D20).
pub struct Authority;

impl receipt::revoke::AuthorityHost for Authority {
    fn ensure_owned_private_directory(&self, path: &Path) -> io::Result<()> {
        super::ensure_owned_private_directory(path)
    }

    fn open_private_update_file(&self, path: &Path) -> io::Result<File> {
        super::open_private_update_file(path)
    }

    fn create_private_append_file(&self, path: &Path) -> io::Result<File> {
        super::create_private_append_file(path)
    }

    fn sync_directory(&self, path: &Path) -> io::Result<()> {
        super::sync_directory(path)
    }
}

/// The revocation-authority directory selected for this process.
///
/// On the qualified Linux bootstrap host a nonempty `XDG_STATE_HOME` selects
/// `$XDG_STATE_HOME/crabinary/authority`; otherwise a nonempty `HOME` selects
/// `$HOME/.local/state/crabinary/authority`. Empty variables count as unset.
/// Other hosts have no qualified state-directory rule yet.
#[must_use]
pub fn authority_directory() -> Option<PathBuf> {
    let state = std::env::var_os("XDG_STATE_HOME");
    let home = std::env::var_os("HOME");
    authority_directory_from(state.as_deref(), home.as_deref())
}

fn authority_directory_from(state: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    state_directory_from(state, home)
}

#[cfg(target_os = "linux")]
fn state_directory_from(state: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(state) = present(state) {
        return Some(PathBuf::from(state).join("crabinary").join("authority"));
    }
    present(home).map(|home| {
        PathBuf::from(home)
            .join(".local")
            .join("state")
            .join("crabinary")
            .join("authority")
    })
}

#[cfg(not(target_os = "linux"))]
fn state_directory_from(state: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let _ = (state, home);
    None
}

#[cfg(target_os = "linux")]
fn present(value: Option<&OsStr>) -> Option<&OsStr> {
    value.filter(|value| !value.is_empty())
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use std::ffi::OsStr;
    use std::path::PathBuf;

    use super::authority_directory_from;

    #[test]
    fn xdg_state_selects_the_authority_directory() {
        check_xdg_state_selects_the_authority_directory();
    }

    fn check_xdg_state_selects_the_authority_directory() {
        let state = OsStr::new("/state");
        let home = OsStr::new("/home");
        assert_eq!(
            authority_directory_from(Some(state), Some(home)),
            Some(PathBuf::from("/state/crabinary/authority"))
        );
    }

    #[test]
    fn linux_state_fallbacks_follow_the_bootstrap_contract() {
        check_linux_state_fallbacks_follow_the_bootstrap_contract();
    }

    fn check_linux_state_fallbacks_follow_the_bootstrap_contract() {
        let empty = OsStr::new("");
        let state = OsStr::new("/state");
        let home = OsStr::new("/home");
        assert_eq!(
            authority_directory_from(None, Some(home)),
            Some(PathBuf::from("/home/.local/state/crabinary/authority"))
        );
        assert_eq!(authority_directory_from(None, None), None);
        assert_eq!(
            authority_directory_from(Some(empty), Some(home)),
            Some(PathBuf::from("/home/.local/state/crabinary/authority"))
        );
        assert_eq!(
            authority_directory_from(Some(state), None),
            Some(PathBuf::from("/state/crabinary/authority"))
        );
    }
}
