//! The host store-directory rule.

use std::ffi::{OsStr, OsString};
use std::path::PathBuf;

/// Returns the caller's raw `CRABINARY_STORE` environment variable, if set (even when empty).
#[must_use]
pub fn raw_store_environment() -> Option<OsString> {
    std::env::var_os("CRABINARY_STORE")
}

/// The store directory selected for this process.
///
/// A nonempty `CRABINARY_STORE` is the product override on every host. On the
/// qualified Linux bootstrap host the fallback is `$XDG_CACHE_HOME/crabinary/store`,
/// else `$HOME/.cache/crabinary/store`, with an empty variable counting as
/// unset. Windows uses an absolute `LOCALAPPDATA` root. On macOS the fallback is
/// `$HOME/Library/Caches/crabinary/store`.
#[must_use]
pub fn store_directory() -> Option<PathBuf> {
    let store = std::env::var_os("CRABINARY_STORE");
    let cache = std::env::var_os(if cfg!(windows) {
        "LOCALAPPDATA"
    } else {
        "XDG_CACHE_HOME"
    });
    let home = std::env::var_os("HOME");
    store_directory_from(store.as_deref(), cache.as_deref(), home.as_deref())
}

fn store_directory_from(
    store: Option<&OsStr>,
    cache: Option<&OsStr>,
    home: Option<&OsStr>,
) -> Option<PathBuf> {
    if let Some(store) = present(store) {
        return Some(PathBuf::from(store));
    }
    cache_directory_from(cache, home)
}

#[cfg(target_os = "linux")]
fn cache_directory_from(cache: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    if let Some(cache) = present(cache) {
        return Some(PathBuf::from(cache).join("crabinary").join("store"));
    }
    present(home).map(|home| {
        PathBuf::from(home)
            .join(".cache")
            .join("crabinary")
            .join("store")
    })
}

#[cfg(windows)]
fn cache_directory_from(cache: Option<&OsStr>, _home: Option<&OsStr>) -> Option<PathBuf> {
    let root = PathBuf::from(present(cache)?);
    root.is_absolute()
        .then(|| root.join("crabinary").join("store"))
}

#[cfg(target_os = "macos")]
fn cache_directory_from(_: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    present(home).map(|home| PathBuf::from(home).join("Library/Caches/crabinary/store"))
}

#[cfg(not(any(target_os = "linux", windows, target_os = "macos")))]
fn cache_directory_from(cache: Option<&OsStr>, home: Option<&OsStr>) -> Option<PathBuf> {
    let _ = (cache, home);
    None
}

fn present(value: Option<&OsStr>) -> Option<&OsStr> {
    value.filter(|value| !value.is_empty())
}

#[cfg(test)]
mod tests {
    use std::ffi::OsStr;
    use std::path::PathBuf;

    use super::store_directory_from;

    #[test]
    fn an_explicit_store_directory_override_wins() {
        check_an_explicit_store_directory_override_wins();
    }

    fn check_an_explicit_store_directory_override_wins() {
        let store = OsStr::new("/store");
        let cache = OsStr::new("/cache");
        let home = OsStr::new("/home");
        assert_eq!(
            store_directory_from(Some(store), Some(cache), Some(home)),
            Some(PathBuf::from("/store"))
        );
    }

    #[test]
    #[cfg(target_os = "macos")]
    fn macos_uses_the_user_cache_when_the_override_is_empty() {
        check_macos_cache_fallback();
    }

    #[cfg(target_os = "macos")]
    fn check_macos_cache_fallback() {
        let home = OsStr::new("/Users/example");
        let empty = OsStr::new("");
        assert_eq!(
            store_directory_from(Some(empty), None, Some(home)),
            Some(PathBuf::from(
                "/Users/example/Library/Caches/crabinary/store"
            ))
        );
        assert_eq!(store_directory_from(None, None, Some(empty)), None);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn linux_cache_fallbacks_follow_the_bootstrap_contract() {
        check_linux_cache_fallbacks_follow_the_bootstrap_contract();
    }

    #[cfg(target_os = "linux")]
    fn check_linux_cache_fallbacks_follow_the_bootstrap_contract() {
        let store = OsStr::new("");
        let cache = OsStr::new("/cache");
        let home = OsStr::new("/home");
        assert_eq!(
            store_directory_from(None, Some(cache), Some(home)),
            Some(PathBuf::from("/cache/crabinary/store"))
        );
        assert_eq!(
            store_directory_from(None, None, Some(home)),
            Some(PathBuf::from("/home/.cache/crabinary/store"))
        );
        assert_eq!(store_directory_from(None, None, None), None);
        assert_eq!(
            store_directory_from(Some(store), Some(cache), None),
            Some(PathBuf::from("/cache/crabinary/store"))
        );
    }
}
