//! Cargo-integrated DAG execution, ephemeral workspace coordinator, and test runner (`SPEC.md` 2.2, 5.4).

use std::path::PathBuf;

use crate::adapter::{UnitId, WorkExplanationRecord, WorkspaceTrust};
use crate::error::CrabinaryError;

/// Top-level CLI operation dispatched by the `crabinary` binary.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum CliCommand {
    /// Run all requested compiler checks without producing linked binaries.
    Check,
    /// Compile and link requested targets.
    Build,
    /// Build and execute the selected binary target.
    Run,
    /// Build and execute selected tests and requested documentation tests.
    Test,
    /// Run the LSP 3.18 server over standard input and output.
    Lsp,
}

/// Parsed CLI request handed from `src/bin/crabinary.rs` to the execution engine.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliRequest {
    /// Requested subcommand.
    pub command: CliCommand,
    /// Starting directory or workspace root.
    pub workspace_root: PathBuf,
    /// Remaining CLI arguments forwarded to planning and execution.
    pub args: Vec<String>,
    /// Trust grant governing build scripts, procedural macros, and external tools.
    pub trust: WorkspaceTrust,
}

/// Result returned after completing a CLI command.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CliOutcome {
    /// Process exit code to report to the caller.
    pub exit_code: i32,
    /// Per-stage reuse and fallback explanations (`SPEC.md` 8).
    pub explanations: Vec<WorkExplanationRecord>,
}

/// Client subscription handle attached to an in-flight workspace coordinator task.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorSubscription {
    /// Request identifier assigned by the coordinator.
    pub request_id: u64,
    /// Root unit being observed.
    pub unit_id: UnitId,
}

impl CoordinatorSubscription {
    /// Cancels only this subscriber's interest without aborting other clients (`SPEC.md` 4.3, 7.4).
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Unimplemented`] until Wave 2 implements the coordinator.
    pub fn cancel(self) -> Result<(), CrabinaryError> {
        Err(CrabinaryError::Unimplemented(
            "execution::CoordinatorSubscription::cancel",
        ))
    }
}

/// Executes a `check`, `build`, `run`, or `test` command against a workspace.
///
/// # Errors
///
/// Returns [`CrabinaryError::Unimplemented`] until Wave 2 implements the DAG executor.
pub fn execute_cli_command(_request: &CliRequest) -> Result<CliOutcome, CrabinaryError> {
    Err(CrabinaryError::Unimplemented(
        "execution::execute_cli_command",
    ))
}
