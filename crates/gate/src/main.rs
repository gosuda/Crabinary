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
mod reconcile;
mod run;
mod scan_floor;
mod scan_manifests;
mod test_row;

fn main() -> std::process::ExitCode {
    if let Some(status) = generate::replay::record::maybe_record_wrapper() {
        return status;
    }
    let args: Vec<String> = std::env::args_os()
        .skip(1)
        .map(|arg| arg.to_string_lossy().into_owned())
        .collect();
    match cli::dispatch(&args) {
        Ok(()) => std::process::ExitCode::SUCCESS,
        Err(failure) => {
            eprintln!("gate: {}", failure.message);
            std::process::ExitCode::from(failure.code)
        }
    }
}
