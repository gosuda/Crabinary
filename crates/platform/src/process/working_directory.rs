//! The host working-directory primitive.

use std::io;
use std::path::PathBuf;

/// The working directory of this process.
///
/// # Errors
///
/// Returns the host error that prevented the lookup.
pub fn working_directory() -> io::Result<PathBuf> {
    std::env::current_dir()
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn the_working_directory_is_the_process_working_directory() {
        check_the_working_directory_is_the_process_working_directory();
    }

    #[cfg(target_os = "linux")]
    fn check_the_working_directory_is_the_process_working_directory() {
        let expected = std::fs::read_link("/proc/self/cwd").unwrap();
        assert_eq!(working_directory().unwrap(), expected);
    }
}
