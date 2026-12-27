//! Internal Cargo runner handoff used after compile validation.

use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{self, Write as _};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};

use super::REMOVED_VARIABLES;

pub(crate) const CAPTURE_INVOCATION: &str = "__crabinary_capture_runner";

enum ChainOutcome {
    Ready(Vec<OsString>),
    Ambiguous,
}

/// Executes the program Cargo selected after the coordinator releases its verification lock.
///
/// # Errors
///
/// Returns an I/O error when spawning or waiting on the target command fails.
pub(crate) fn capture_runner(args: &[OsString]) -> io::Result<u8> {
    if args.len() < 3 {
        return Ok(101);
    }
    let Some(control_dir) = resolve_control_dir(&args[0]) else {
        return Ok(101);
    };
    if !wait_for_release(&control_dir) {
        return Ok(101);
    }
    let terminal_stdout = args[1].to_str() == Some("terminal");
    let expanded = match expand_chained_argv(&control_dir, &args[2..]) {
        ChainOutcome::Ready(words) if !words.is_empty() => words,
        ChainOutcome::Ready(_) => return Ok(101),
        ChainOutcome::Ambiguous => {
            eprintln!(
                "error: several matching instances of `target.'cfg(..)'.runner` in configurations"
            );
            return Ok(101);
        }
    };
    execute_captured(&control_dir, &expanded[0], &expanded[1..], terminal_stdout)
}

fn expand_chained_argv(control_dir: &Path, tail: &[OsString]) -> ChainOutcome {
    let Some(head_str) = tail.first().and_then(|val| val.to_str()) else {
        return ChainOutcome::Ready(tail.to_vec());
    };
    if !head_str.starts_with("chain-") {
        return ChainOutcome::Ready(tail.to_vec());
    }
    let Ok(bytes) = fs::read(control_dir.join(head_str)) else {
        return ChainOutcome::Ready(tail.to_vec());
    };
    if bytes.starts_with(b"AMBIGUOUS\0") {
        return ChainOutcome::Ambiguous;
    }
    let Some(payload) = bytes.strip_prefix(b"OK\0") else {
        return ChainOutcome::Ready(Vec::new());
    };
    let mut out = decode_nul_words(payload);
    out.extend_from_slice(&tail[1..]);
    ChainOutcome::Ready(out)
}

fn decode_nul_words(payload: &[u8]) -> Vec<OsString> {
    payload
        .split(|&b| b == 0)
        .filter(|part| !part.is_empty())
        .map(|part| OsString::from(String::from_utf8_lossy(part).into_owned()))
        .collect()
}

fn resolve_control_dir(arg: &OsString) -> Option<PathBuf> {
    if arg.to_str() == Some("__crabinary_env_dir") {
        return std::env::var_os("CRABINARY_CAPTURE_DIR").map(PathBuf::from);
    }
    Some(PathBuf::from(arg))
}

fn wait_for_release(control_dir: &Path) -> bool {
    let Ok(hold) = File::open(control_dir.join("hold")) else {
        return false;
    };
    if hold.lock_shared().is_err() {
        return false;
    }
    drop(hold);
    control_dir.join("allow").is_file()
}

fn execute_captured(
    control_dir: &Path,
    program: &OsString,
    args: &[OsString],
    terminal_stdout: bool,
) -> io::Result<u8> {
    let orig_rustc = std::env::var_os("CRABINARY_ORIG_RUSTC");
    let orig_rustdoc = std::env::var_os("CRABINARY_ORIG_RUSTDOC");
    let orig_path = std::env::var_os("CRABINARY_ORIG_PATH");
    let tty_path = std::env::var_os("CRABINARY_CAPTURE_TTY");
    let mut command = Command::new(program);
    command.args(args);
    if terminal_stdout && let Some(stdio) = open_terminal_stdout_stdio(tty_path.as_deref()) {
        command.stdout(stdio);
    }
    for name in REMOVED_VARIABLES {
        command.env_remove(name);
    }
    restore_tool_variable(&mut command, "RUSTC", orig_rustc);
    restore_tool_variable(&mut command, "RUSTDOC", orig_rustdoc);
    restore_tool_variable(&mut command, "PATH", orig_path);
    let mut child = command.spawn()?;
    record_spawned_child(control_dir, child.id());
    let status = child.wait()?;
    Ok(u8::try_from(platform::process::exit_code(status)).unwrap_or(101))
}

fn restore_tool_variable(command: &mut Command, key: &str, original: Option<OsString>) {
    match original {
        Some(value) => {
            command.env(key, value);
        }
        None => {
            command.env_remove(key);
        }
    }
}

fn open_terminal_stdout_stdio(tty_hint: Option<&std::ffi::OsStr>) -> Option<Stdio> {
    if let Some(path) = tty_hint.filter(|val| !val.is_empty())
        && let Ok(file) = File::options().write(true).open(Path::new(path))
    {
        return Some(Stdio::from(file));
    }
    #[cfg(unix)]
    {
        File::options()
            .write(true)
            .open("/dev/tty")
            .ok()
            .map(Stdio::from)
    }
    #[cfg(not(unix))]
    {
        None
    }
}

fn record_spawned_child(control_dir: &Path, pid: u32) {
    let Ok(Some(start)) = platform::process::start_token(pid) else {
        return;
    };
    if let Ok(mut file) = File::options()
        .create(true)
        .append(true)
        .open(control_dir.join("children"))
    {
        let _ = writeln!(file, "{pid} {start}");
    }
}
