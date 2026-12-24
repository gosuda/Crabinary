use std::path::{Path, PathBuf};

use crate::restart::PathCodec;

pub(crate) static TEST_PATH_CODEC: TestPathCodec = TestPathCodec;

#[derive(Debug)]
pub(crate) struct TestPathCodec;

impl PathCodec for TestPathCodec {
    #[cfg(unix)]
    fn encode_path(&self, path: &Path) -> Vec<u8> {
        use std::os::unix::ffi::OsStrExt as _;

        path.as_os_str().as_bytes().to_vec()
    }

    #[cfg(windows)]
    fn encode_path(&self, path: &Path) -> Vec<u8> {
        use std::os::windows::ffi::OsStrExt as _;

        let mut out = Vec::new();
        for unit in path.as_os_str().encode_wide() {
            out.extend_from_slice(&unit.to_le_bytes());
        }
        out
    }

    #[cfg(unix)]
    fn decode_path(&self, bytes: &[u8]) -> Option<PathBuf> {
        use std::os::unix::ffi::OsStringExt as _;

        Some(PathBuf::from(std::ffi::OsString::from_vec(bytes.to_vec())))
    }

    #[cfg(windows)]
    fn decode_path(&self, bytes: &[u8]) -> Option<PathBuf> {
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
}
