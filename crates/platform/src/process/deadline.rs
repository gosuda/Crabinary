//! Host deadline execution primitives.

use std::ffi::OsStr;
use std::io;
use std::process::Command;

#[cfg(target_os = "linux")]
/// A command that runs `program` under a whole-second wall-clock deadline.
///
/// The returned command has no program arguments yet; its caller appends them.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no deadline-command implementation.
pub fn command_with_deadline(program: impl AsRef<OsStr>, seconds: u64) -> io::Result<Command> {
    let mut command = Command::new("timeout");
    command.arg(seconds.to_string()).arg(program);
    Ok(command)
}

#[cfg(not(target_os = "linux"))]
/// A command that runs `program` under a whole-second wall-clock deadline.
///
/// The returned command has no program arguments yet; its caller appends them.
///
/// # Errors
///
/// Returns `Unsupported` on a host with no deadline-command implementation.
pub fn command_with_deadline(program: impl AsRef<OsStr>, seconds: u64) -> io::Result<Command> {
    let _ = (program, seconds);
    Err(super::unsupported())
}

#[cfg(test)]
mod tests {
    #[cfg(target_os = "linux")]
    use super::*;
    #[cfg(target_os = "linux")]
    use crate::process::exit_code;

    #[test]
    #[cfg(target_os = "linux")]
    fn a_deadline_command_expires_a_sleeping_child() {
        check_a_deadline_command_expires_a_sleeping_child();
    }

    #[cfg(target_os = "linux")]
    fn check_a_deadline_command_expires_a_sleeping_child() {
        let mut command = command_with_deadline("sh", 1).expect("the host has deadline commands");
        let output = command
            .args(["-c", "sleep 5"])
            .output()
            .expect("the deadline probe runs");
        assert_eq!(exit_code(output.status), 124);
    }
}
