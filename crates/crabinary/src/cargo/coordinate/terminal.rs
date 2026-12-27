//! Interactive-terminal Cargo runtime validation and direct execution.

use std::io::{self, IsTerminal as _};
use std::path::Path;

use super::super::request::{CargoRequest, ExecutionKind};
use super::super::verify::VerifiedUnits;
use super::outcome::CoordinatorFailure;

pub(super) fn use_direct_terminal_runtime(req: &CargoRequest) -> bool {
    req.execution == ExecutionKind::RunsCode
        && !req.user_wants_json_stdout
        && io::stdout().is_terminal()
}

pub(super) fn spawn_direct_terminal_runtime(
    req: &CargoRequest,
    policy_hex: &str,
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    match validate_terminal_compile(req, policy_hex, store_dir, adapter_copy)? {
        TerminalCompile::Retry => Ok(None),
        TerminalCompile::Finished(code, verified) => Ok(Some((code, verified))),
        TerminalCompile::Ready(verified) => {
            run_validated_terminal(req, policy_hex, store_dir, adapter_copy, verified)
        }
    }
}

enum TerminalCompile {
    Retry,
    Finished(u8, VerifiedUnits),
    Ready(VerifiedUnits),
}

fn validate_terminal_compile(
    req: &CargoRequest,
    policy_hex: &str,
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
) -> Result<TerminalCompile, CoordinatorFailure> {
    let (mut child, mut reader) = super::spawn_cargo_with_stdout(
        req,
        &req.validation_args,
        policy_hex,
        store_dir,
        adapter_copy,
    )?;
    let (buffered_stdout, verified) =
        super::read_and_verify_build(req, policy_hex, &mut child, &mut reader)?;
    if super::used_grants_revoked(&verified.grants) {
        drop(reader);
        super::kill_and_reap(&mut child);
        return Ok(TerminalCompile::Retry);
    }
    forward_compile_stdout(&mut child, reader, &buffered_stdout)?;
    let status = child
        .wait()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    Ok(compile_outcome(status, verified))
}

fn forward_compile_stdout(
    child: &mut std::process::Child,
    reader: std::io::BufReader<std::process::ChildStdout>,
    buffered_stdout: &[u8],
) -> Result<(), CoordinatorFailure> {
    if let Err(error) = super::forward_live_runtime_stdout(reader, buffered_stdout) {
        super::kill_and_reap(child);
        return Err(CoordinatorFailure::StdoutForwardFailed(error.to_string()));
    }
    Ok(())
}

fn compile_outcome(status: std::process::ExitStatus, verified: VerifiedUnits) -> TerminalCompile {
    if super::used_grants_revoked(&verified.grants) {
        return TerminalCompile::Retry;
    }
    let code = u8::try_from(status.code().unwrap_or(101)).unwrap_or(101);
    if code == 0 {
        TerminalCompile::Ready(verified)
    } else {
        TerminalCompile::Finished(code, verified)
    }
}

fn run_validated_terminal(
    req: &CargoRequest,
    policy_hex: &str,
    store_dir: Option<&Path>,
    adapter_copy: Option<&Path>,
    verified: VerifiedUnits,
) -> Result<Option<(u8, VerifiedUnits)>, CoordinatorFailure> {
    let crab = platform::process::current_executable()
        .map_err(|err| CoordinatorFailure::StdoutForwardFailed(err.to_string()))?;
    let mut command = super::build_cargo_command(
        req,
        &req.terminal_args,
        &crab,
        policy_hex,
        store_dir,
        adapter_copy,
        false,
    );
    let mut child = command
        .spawn()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    let status = child
        .wait()
        .map_err(|_| CoordinatorFailure::StoreWriteFailed(req.receipts_dir.clone()))?;
    super::post_wait_outcome(req, status, verified)
}
