//! Unified CLI and LSP entrypoint for Crabinary (`SPEC.md` 1.1).

use std::env;
use std::path::PathBuf;
use std::process::ExitCode;

use crabinary::adapter::{TrustGrant, WorkspaceTrust};
use crabinary::error::CrabinaryError;
use crabinary::execution::{CliCommand, CliRequest, execute_cli_command};
use crabinary::lsp::{WorkerRole, run_lsp_stdio, run_worker};

fn run() -> Result<i32, CrabinaryError> {
    let mut args = env::args().skip(1);
    let Some(first) = args.next() else {
        return Err(CrabinaryError::InvalidInput {
            context: "crabinary",
            detail: "expected one of: check, build, run, test, lsp".to_owned(),
        });
    };

    if first == "--worker" {
        let role_arg = args.next().ok_or_else(|| CrabinaryError::InvalidInput {
            context: "crabinary --worker",
            detail: "expected role: syntax, semantic, or external".to_owned(),
        })?;
        let role =
            WorkerRole::from_cli_arg(&role_arg).ok_or_else(|| CrabinaryError::InvalidInput {
                context: "crabinary --worker",
                detail: format!("unknown worker role `{role_arg}`"),
            })?;
        run_worker(role)?;
        return Ok(0);
    }

    let command = match first.as_str() {
        "check" => CliCommand::Check,
        "build" => CliCommand::Build,
        "run" => CliCommand::Run,
        "test" => CliCommand::Test,
        "lsp" => {
            run_lsp_stdio()?;
            return Ok(0);
        }
        other => {
            return Err(CrabinaryError::InvalidInput {
                context: "crabinary",
                detail: format!("unknown subcommand `{other}`"),
            });
        }
    };

    let workspace_root = env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    let request = CliRequest {
        command,
        trust: WorkspaceTrust::Trusted(TrustGrant::full(workspace_root.clone())),
        workspace_root,
        args: args.collect(),
    };
    let outcome = execute_cli_command(&request)?;
    Ok(outcome.exit_code)
}

fn main() -> ExitCode {
    match run() {
        Ok(code) => u8::try_from(code).map_or(ExitCode::FAILURE, ExitCode::from),
        Err(err) => {
            eprintln!("crabinary: {err}");
            ExitCode::FAILURE
        }
    }
}
