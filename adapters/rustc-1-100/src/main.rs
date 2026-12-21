//! Executable entrypoint for the `rustc` 1.100.1 compiler adapter.

#![feature(rustc_private)]

extern crate rustc_ast;
extern crate rustc_driver;
extern crate rustc_errors;
extern crate rustc_parse;
extern crate rustc_session;
extern crate rustc_span;

mod fragment;

use std::env;
use std::fs::{self, File};
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::os::unix::fs::{MetadataExt, OpenOptionsExt};
use std::os::unix::process::CommandExt;
use std::path::Path;
use std::process::{Command, ExitCode};

use crabinary_rustc_1_100::{
    AdapterWorkerMode, DEFAULT_SYSROOT, run_compiler_worker, run_ipc_loop, run_under_driver_guard,
};
use rustix::fs::OFlags;

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match (args.next().as_deref(), args.next().as_deref(), args.count()) {
        (Some("--print-sysroot"), None, 0) => {
            run_under_driver_guard(|| println!("{DEFAULT_SYSROOT}"))
        }
        (Some("--boundary-fragments"), None, 0) => {
            rustc_driver::catch_with_exit_code(fragment::run)
        }
        (Some("--ipc"), None, 0) => match env::var_os("CRABINARY_OBSERVE_FILE") {
            None => run_worker(AdapterWorkerMode::Full),
            Some(path) => start_observed_worker(Path::new(&path)).unwrap_or_else(|err| {
                eprintln!("crabinary-rustc-1-100: cannot bind observation channel: {err}");
                ExitCode::FAILURE
            }),
        },
        (Some("--ipc-unit"), fd, 0) => {
            if let Some(fd) = fd
                && let Err(err) = isolate_observer(fd)
            {
                eprintln!("crabinary-rustc-1-100: invalid observation channel: {err}");
                return ExitCode::FAILURE;
            }
            run_worker(AdapterWorkerMode::Full)
        }
        (Some("--worker"), Some("syntax"), 0) => run_worker(AdapterWorkerMode::Syntax),
        (Some("--worker"), Some("semantic"), 0) => run_worker(AdapterWorkerMode::Semantic),
        _ => {
            eprintln!(
                "crabinary-rustc-1-100: expected --print-sysroot, --ipc, --worker syntax, or --worker semantic"
            );
            ExitCode::FAILURE
        }
    }
}

fn start_observed_worker(path: &Path) -> io::Result<ExitCode> {
    if !path.is_absolute() {
        return Err(io::Error::other("observation path must be absolute"));
    }
    let file = File::options()
        .create(true)
        .append(true)
        .custom_flags((OFlags::NONBLOCK | OFlags::NOCTTY).bits().cast_signed())
        .open(path)?;
    validate_observer(&file.metadata()?)?;
    rustix::io::fcntl_setfd(&file, rustix::io::FdFlags::empty())?;
    Err(Command::new(env::current_exe()?)
        .arg("--ipc-unit")
        .arg(file.as_raw_fd().to_string())
        .env_remove("CRABINARY_OBSERVE_FILE")
        .exec())
}

fn validate_observer(sink: &fs::Metadata) -> io::Result<()> {
    if !sink.is_file() {
        return Err(io::Error::other("observation requires a regular file"));
    }
    let protocol = fs::metadata("/proc/self/fd/1")?;
    if (sink.dev(), sink.ino()) == (protocol.dev(), protocol.ino()) {
        return Err(io::Error::other("observation aliases protocol stdout"));
    }
    Ok(())
}

fn isolate_observer(fd: &str) -> io::Result<()> {
    let fd = fd
        .parse::<i32>()
        .ok()
        .filter(|&fd| fd > 2)
        .ok_or_else(|| io::Error::other("expected a dedicated descriptor"))?;
    validate_observer(&fs::metadata(format!("/proc/self/fd/{fd}"))?)?;
    // SAFETY: procfs confirmed this open descriptor; startup is single-threaded and no close intervenes.
    let file = unsafe { BorrowedFd::borrow_raw(fd) };
    rustix::io::fcntl_setfd(file, rustix::io::FdFlags::CLOEXEC)?;
    Ok(())
}

fn redirect_stdio(source: BorrowedFd<'_>, destination: BorrowedFd<'_>) -> io::Result<()> {
    unsafe extern "C" {
        fn dup2(old: i32, new: i32) -> i32;
    }

    loop {
        // SAFETY: Both descriptors stay borrowed across the atomic replacement. Only this isolated worker redirects stdio, at startup or under its serialized compile lock.
        if unsafe { dup2(source.as_raw_fd(), destination.as_raw_fd()) } >= 0 {
            return Ok(());
        }
        let error = io::Error::last_os_error();
        if error.kind() != io::ErrorKind::Interrupted {
            return Err(error);
        }
    }
}

fn isolate_protocol_output() -> io::Result<File> {
    let stdout = io::stdout();
    let protocol = stdout.as_fd().try_clone_to_owned()?;
    redirect_stdio(io::stderr().as_fd(), stdout.as_fd())?;
    Ok(File::from(protocol))
}

fn run_worker(mode: AdapterWorkerMode) -> ExitCode {
    let protocol = match isolate_protocol_output() {
        Ok(file) => file,
        Err(err) => {
            eprintln!("crabinary-rustc-1-100: cannot isolate IPC: {err}");
            return ExitCode::FAILURE;
        }
    };
    let input = io::stdin().lock();
    let result = match mode {
        AdapterWorkerMode::Full => run_compiler_worker(input, protocol, |source| {
            redirect_stdio(source, io::stderr().as_fd())
        }),
        AdapterWorkerMode::Syntax | AdapterWorkerMode::Semantic => {
            run_ipc_loop(input, protocol, mode)
        }
    };
    match result {
        Ok(()) => ExitCode::SUCCESS,
        Err(err) => {
            eprintln!("crabinary-rustc-1-100: worker error: {err}");
            ExitCode::FAILURE
        }
    }
}

#[test]
fn observation_rejects_protocol_stdout_before_isolation() -> io::Result<()> {
    let alias = io::stdout().as_fd().try_clone_to_owned()?;
    assert!(isolate_observer(&alias.as_raw_fd().to_string()).is_err());
    Ok(())
}
