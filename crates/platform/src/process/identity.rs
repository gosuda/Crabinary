//! Identity of the host process.

use super::ProcessId;

/// The identifier of this process.
#[must_use]
pub fn current_process_id() -> ProcessId {
    std::process::id()
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::*;

    #[test]
    #[cfg(target_os = "linux")]
    fn the_current_process_id_is_the_process_id() {
        check_the_current_process_id_is_the_process_id();
    }

    #[cfg(target_os = "linux")]
    fn check_the_current_process_id_is_the_process_id() {
        let stat = std::fs::read_to_string("/proc/self/stat").unwrap();
        let expected: ProcessId = stat.split_whitespace().next().unwrap().parse().unwrap();
        assert_eq!(current_process_id(), expected);
    }
}
