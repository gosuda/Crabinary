//! Host file-descriptor paths.

use std::fs::File;
use std::io;
use std::path::PathBuf;

#[cfg(any(target_os = "linux", target_os = "macos"))]
/// The host path of the open file description behind `file`.
///
/// The path stays bound to that open file description while `file` remains
/// open, even when another file replaces the original directory entry.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no descriptor-path implementation.
pub fn descriptor_path(file: &File) -> io::Result<PathBuf> {
    use std::os::fd::AsRawFd as _;

    #[cfg(target_os = "linux")]
    let directory = "/proc/self/fd";
    #[cfg(target_os = "macos")]
    let directory = "/dev/fd";
    Ok(PathBuf::from(directory).join(file.as_raw_fd().to_string()))
}

#[cfg(not(any(target_os = "linux", target_os = "macos")))]
/// The host path of the open file description behind `file`.
///
/// The path stays bound to that open file description while `file` remains
/// open, even when another file replaces the original directory entry.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no descriptor-path implementation.
pub fn descriptor_path(file: &File) -> io::Result<PathBuf> {
    let _ = file;
    Err(super::unsupported())
}

#[cfg(test)]
#[cfg(any(target_os = "linux", target_os = "macos"))]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    fn unique_path(name: &str) -> PathBuf {
        let nanos = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("the host clock is after the epoch")
            .as_nanos();
        std::env::temp_dir().join(format!(
            "platform-descriptor-{name}-{}-{nanos}",
            std::process::id()
        ))
    }

    #[test]
    fn a_descriptor_path_survives_replacement_of_its_name() {
        check_a_descriptor_path_survives_replacement_of_its_name();
    }

    fn check_a_descriptor_path_survives_replacement_of_its_name() {
        let path = unique_path("original");
        let replacement = unique_path("replacement");
        std::fs::write(&path, b"verified").expect("the original file is written");
        let file = File::open(&path).expect("the original file opens");
        std::fs::write(&replacement, b"replacement").expect("the replacement file is written");
        std::fs::rename(&replacement, &path).expect("the replacement takes the original name");

        let descriptor = descriptor_path(&file).expect("the host exposes descriptor paths");
        let found = std::fs::read(descriptor).expect("the descriptor path opens");

        let _ = std::fs::remove_file(&path);
        assert_eq!(found, b"verified");
    }
}
