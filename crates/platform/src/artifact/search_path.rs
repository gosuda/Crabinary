use std::ffi::{OsStr, OsString};
use std::path::{Path, PathBuf};

/// The host executable search path with `first` before every inherited `PATH` entry.
///
/// `split_paths` "[p]arses input according to platform conventions for the
/// `PATH` environment variable" and `join_paths` "[j]oins a collection of
/// Paths appropriately for the `PATH` environment variable":
/// <https://doc.rust-lang.org/1.101.0/std/env/fn.split_paths.html>
/// <https://doc.rust-lang.org/1.101.0/std/env/fn.join_paths.html>
///
/// # Errors
///
/// Returns `JoinPathsError` when a component is invalid in the host `PATH` form
/// or the host has no `PATH`-like variable.
pub fn executable_search_path_with_first(
    first: &Path,
) -> Result<OsString, std::env::JoinPathsError> {
    executable_search_path_with_inherited(first, std::env::var_os("PATH").as_deref())
}

/// The entries of one host `PATH`-list value.
#[must_use]
pub fn search_path_entries(value: &OsStr) -> Vec<PathBuf> {
    std::env::split_paths(value).collect()
}

/// The host dynamic-library search path formed from `paths`.
///
/// Cargo passes dynamic-library entries through `std::env::join_paths`, the
/// host `PATH`-list serializer, before setting the host dynamic-library
/// variable:
/// <https://github.com/rust-lang/cargo/blob/75508e48b607ef099c71f8d8dd618afd1841688a/crates/cargo-util/src/paths.rs#L15-L35>
/// <https://github.com/rust-lang/cargo/blob/75508e48b607ef099c71f8d8dd618afd1841688a/src/compiler/compilation.rs#L432-L434>
///
/// # Errors
///
/// Returns `JoinPathsError` when a component is invalid in the host `PATH` form
/// or the host has no `PATH`-like variable.
pub fn dynamic_library_search_path(
    paths: &[PathBuf],
) -> Result<OsString, std::env::JoinPathsError> {
    std::env::join_paths(paths)
}

fn executable_search_path_with_inherited(
    first: &Path,
    inherited: Option<&OsStr>,
) -> Result<OsString, std::env::JoinPathsError> {
    let mut paths = vec![first.to_path_buf()];
    if let Some(inherited) = inherited {
        paths.extend(search_path_entries(inherited));
    }
    std::env::join_paths(paths)
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use std::os::unix::ffi::OsStringExt as _;

    use std::path::PathBuf;

    use super::*;

    #[test]
    fn executable_search_paths_put_first_before_inherited_entries() {
        check_executable_search_paths_put_first_before_inherited_entries();
    }

    fn check_executable_search_paths_put_first_before_inherited_entries() {
        #[cfg(unix)]
        let inherited = OsStr::new("/bin:/usr/bin");
        #[cfg(windows)]
        let inherited = OsStr::new("C:\\Windows;C:\\Tools");
        let found =
            executable_search_path_with_inherited(Path::new("/first"), Some(inherited)).unwrap();

        #[cfg(unix)]
        assert_eq!(found, OsString::from("/first:/bin:/usr/bin"));
        #[cfg(windows)]
        assert_eq!(found, OsString::from("/first;C:\\Windows;C:\\Tools"));
    }

    #[test]
    fn executable_search_paths_use_first_alone_without_an_inherited_path() {
        check_executable_search_paths_use_first_alone_without_an_inherited_path();
    }

    fn check_executable_search_paths_use_first_alone_without_an_inherited_path() {
        let found = executable_search_path_with_inherited(Path::new("/first"), None).unwrap();
        assert_eq!(found, OsString::from("/first"));
    }

    #[cfg(unix)]
    #[test]
    fn executable_search_paths_preserve_empty_and_nonunicode_inherited_entries() {
        check_executable_search_paths_preserve_empty_and_nonunicode_inherited_entries();
    }

    #[cfg(unix)]
    fn check_executable_search_paths_preserve_empty_and_nonunicode_inherited_entries() {
        let mut inherited = b"/bin::/usr/bin".to_vec();
        inherited.push(0xff);
        let inherited = OsString::from_vec(inherited);
        let found =
            executable_search_path_with_inherited(Path::new("/first"), Some(&inherited)).unwrap();

        let mut expected = b"/first:/bin::/usr/bin".to_vec();
        expected.push(0xff);
        assert_eq!(found.into_vec(), expected);
    }

    #[test]
    fn executable_search_paths_reject_a_host_separator_inside_first() {
        check_executable_search_paths_reject_a_host_separator_inside_first();
    }

    fn check_executable_search_paths_reject_a_host_separator_inside_first() {
        #[cfg(unix)]
        let first = Path::new("/bad:path");
        #[cfg(windows)]
        let first = Path::new("bad\"path");
        assert!(executable_search_path_with_inherited(first, None).is_err());
    }

    #[cfg(unix)]
    #[test]
    fn search_path_entries_preserve_empty_and_nonunicode_entries() {
        check_search_path_entries_preserve_empty_and_nonunicode_entries();
    }

    #[cfg(unix)]
    fn check_search_path_entries_preserve_empty_and_nonunicode_entries() {
        let mut raw = b"/bin::/opt".to_vec();
        raw.push(0xff);
        let raw = OsString::from_vec(raw);
        let entries = search_path_entries(&raw);

        let mut nonunicode = b"/opt".to_vec();
        nonunicode.push(0xff);
        assert_eq!(
            entries,
            [
                PathBuf::from("/bin"),
                PathBuf::new(),
                PathBuf::from(OsString::from_vec(nonunicode)),
            ]
        );
    }

    #[cfg(unix)]
    #[test]
    fn dynamic_library_search_paths_preserve_empty_and_nonunicode_entries() {
        check_dynamic_library_search_paths_preserve_empty_and_nonunicode_entries();
    }

    #[cfg(unix)]
    fn check_dynamic_library_search_paths_preserve_empty_and_nonunicode_entries() {
        let mut nonunicode = b"/lib".to_vec();
        nonunicode.push(0xff);
        let paths = vec![
            PathBuf::from("/first"),
            PathBuf::new(),
            PathBuf::from(OsString::from_vec(nonunicode)),
        ];
        let found = dynamic_library_search_path(&paths).unwrap();

        let mut expected = b"/first::/lib".to_vec();
        expected.push(0xff);
        assert_eq!(found.into_vec(), expected);
    }

    #[test]
    fn dynamic_library_search_paths_reject_a_host_separator_inside_a_component() {
        check_dynamic_library_search_paths_reject_a_host_separator_inside_a_component();
    }

    fn check_dynamic_library_search_paths_reject_a_host_separator_inside_a_component() {
        #[cfg(unix)]
        let component = PathBuf::from("/bad:path");
        #[cfg(windows)]
        let component = PathBuf::from("bad\"path");
        assert!(dynamic_library_search_path(&[component]).is_err());
    }
}
