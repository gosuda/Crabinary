//! Lossless host-local path byte encoding.

use std::path::{Path, PathBuf};

/// Encodes `path` in the lossless host-local persistent representation.
///
/// Unix hosts use their specified raw path bytes. Windows hosts use their
/// specified wide path units as little-endian bytes. The representation is
/// host-local, not a portable interchange format.
#[cfg(unix)]
#[must_use]
pub fn encode_path(path: &Path) -> Vec<u8> {
    use std::os::unix::ffi::OsStrExt as _;

    path.as_os_str().as_bytes().to_vec()
}

/// Encodes `path` in the lossless host-local persistent representation.
///
/// Unix hosts use their specified raw path bytes. Windows hosts use their
/// specified wide path units as little-endian bytes. The representation is
/// host-local, not a portable interchange format.
#[cfg(windows)]
#[must_use]
pub fn encode_path(path: &Path) -> Vec<u8> {
    use std::os::windows::ffi::OsStrExt as _;

    let mut out = Vec::new();
    for unit in path.as_os_str().encode_wide() {
        out.extend_from_slice(&unit.to_le_bytes());
    }
    out
}

/// Decodes bytes produced by [`encode_path`] on this host.
///
/// Windows input with an odd byte count is not a wide-unit sequence and is
/// rejected. Unix input is accepted as raw path bytes.
#[cfg(unix)]
#[must_use]
pub fn decode_path(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::unix::ffi::OsStringExt as _;

    Some(PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec())))
}

/// Decodes bytes produced by [`encode_path`] on this host.
///
/// Windows input with an odd byte count is not a wide-unit sequence and is
/// rejected. Unix input is accepted as raw path bytes.
#[cfg(windows)]
#[must_use]
pub fn decode_path(bytes: &[u8]) -> Option<PathBuf> {
    use std::os::windows::ffi::OsStringExt as _;

    if bytes.len() % 2 != 0 {
        return None;
    }
    let wide: Vec<u16> = bytes
        .chunks_exact(2)
        .map(|unit| u16::from_le_bytes([unit[0], unit[1]]))
        .collect();
    Some(PathBuf::from(std::ffi::OsString::from_wide(&wide)))
}

#[cfg(test)]
mod tests {
    #[cfg(unix)]
    use super::*;

    #[test]
    #[cfg(unix)]
    fn nonunicode_path_bytes_round_trip() {
        check_nonunicode_path_bytes_round_trip();
    }

    #[cfg(unix)]
    fn check_nonunicode_path_bytes_round_trip() {
        use std::os::unix::ffi::OsStringExt as _;

        let bytes = b"source-\xff/lib.rs".to_vec();
        let path = PathBuf::from(std::ffi::OsString::from_vec(bytes.clone()));
        assert_eq!(encode_path(&path), bytes);
        assert_eq!(decode_path(&bytes), Some(path));
    }

    #[test]
    #[cfg(unix)]
    fn empty_path_bytes_round_trip() {
        check_empty_path_bytes_round_trip();
    }

    #[cfg(unix)]
    fn check_empty_path_bytes_round_trip() {
        let path = PathBuf::new();
        let encoded = encode_path(&path);
        assert_eq!(encoded, Vec::<u8>::new());
        assert_eq!(decode_path(&encoded), Some(path));
    }
}
