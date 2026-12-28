//! Host exit-status facts.

use std::process::ExitStatus;

/// The host completion kind of one process.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum ExitKind {
    /// The process returned this status code.
    Code(i32),
    /// The host terminated the process with this signal.
    Signal(i32),
    /// The host did not report a code or termination signal.
    Unknown,
}

/// The completion kind of `status`.
#[must_use]
pub fn exit_kind(status: ExitStatus) -> ExitKind {
    if let Some(code) = status.code() {
        return ExitKind::Code(code);
    }
    termination_signal(status).map_or(ExitKind::Unknown, ExitKind::Signal)
}

/// The numeric status of `status`, using the host shell's signal encoding.
#[must_use]
pub fn exit_code(status: ExitStatus) -> i32 {
    match exit_kind(status) {
        ExitKind::Code(code) => code,
        ExitKind::Signal(signal) => 128 + signal,
        ExitKind::Unknown => -1,
    }
}

#[cfg(unix)]
fn termination_signal(status: ExitStatus) -> Option<i32> {
    use std::os::unix::process::ExitStatusExt as _;

    status.signal()
}

#[cfg(not(unix))]
fn termination_signal(status: ExitStatus) -> Option<i32> {
    let _ = status;
    None
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::*;

    #[cfg(target_os = "linux")]
    fn status(arguments: &[&str]) -> ExitStatus {
        Command::new("sh")
            .args(arguments)
            .status()
            .expect("the shell status probe runs")
    }

    #[cfg(target_os = "linux")]
    use std::process::Command;

    #[test]
    #[cfg(target_os = "linux")]
    fn an_exit_code_keeps_its_reported_status() {
        check_an_exit_code_keeps_its_reported_status();
    }

    #[cfg(target_os = "linux")]
    fn check_an_exit_code_keeps_its_reported_status() {
        let found = status(&["-c", "exit 3"]);
        assert_eq!(exit_kind(found), ExitKind::Code(3));
        assert_eq!(exit_code(found), 3);
    }

    #[test]
    #[cfg(target_os = "linux")]
    fn a_signal_uses_the_host_shell_status_encoding() {
        check_a_signal_uses_the_host_shell_status_encoding();
    }

    #[cfg(target_os = "linux")]
    fn check_a_signal_uses_the_host_shell_status_encoding() {
        let found = status(&["-c", "kill -TERM $$"]);
        assert_eq!(exit_kind(found), ExitKind::Signal(15));
        assert_eq!(exit_code(found), 143);
    }
}
