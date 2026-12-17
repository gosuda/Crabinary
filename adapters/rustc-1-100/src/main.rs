//! Executable entrypoint for the `rustc` 1.100.1 compiler adapter.

#![feature(rustc_private)]

extern crate rustc_driver;

use std::env;
use std::process::ExitCode;

use crabinary_rustc_1_100::{DEFAULT_SYSROOT, run_under_driver_guard};

fn main() -> ExitCode {
    let mut args = env::args().skip(1);
    match args.next().as_deref() {
        Some("--print-sysroot") if args.next().is_none() => {
            run_under_driver_guard(|| println!("{DEFAULT_SYSROOT}"))
        }
        Some(flag) => {
            eprintln!("crabinary-rustc-1-100: unsupported or unimplemented argument `{flag}`");
            ExitCode::FAILURE
        }
        None => {
            eprintln!("crabinary-rustc-1-100: binary IPC worker loop is not implemented yet");
            ExitCode::FAILURE
        }
    }
}
