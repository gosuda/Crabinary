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
use std::fs::File;
use std::io;
use std::os::fd::{AsFd, AsRawFd, BorrowedFd};
use std::process::ExitCode;

use crabinary_rustc_1_100::{
    AdapterWorkerMode, DEFAULT_SYSROOT, run_compiler_worker, run_ipc_loop, run_under_driver_guard,
};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match (args.next().as_deref(), args.next().as_deref(), args.count()) {
        (Some("--print-sysroot"), None, 0) => {
            run_under_driver_guard(|| println!("{DEFAULT_SYSROOT}"))
        }
        (Some("--boundary-fragments"), None, 0) => {
            rustc_driver::catch_with_exit_code(fragment::run)
        }
        (Some("--ipc"), None, 0) => run_worker(AdapterWorkerMode::Full),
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
