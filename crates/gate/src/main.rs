//! The gate command that grants stages from measured runs.
#![forbid(unsafe_code)]

mod cargo_compat;
mod cli;
mod compare;
mod corpus;
mod docs;
mod failure;
mod fault;
#[cfg(test)]
mod fixture;
mod generate;
mod manifest;
mod measure;
mod pin;
mod promote;
mod reconcile;
mod run;
mod scan_floor;
mod scan_manifests;
mod test_row;

fn main() -> std::process::ExitCode {
    let mut args = Vec::new();
    for arg in std::env::args_os().skip(1) {
        match arg.into_string() {
            Ok(arg) => args.push(arg),
            Err(arg) => {
                eprintln!("gate: invalid argument: {}", arg.to_string_lossy());
                return std::process::ExitCode::from(2);
            }
        }
    }
    match cli::dispatch(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("gate: {}", failure.message);
            std::process::ExitCode::from(failure.code)
        }
    }
}
