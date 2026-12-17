//! Cargo-integrated DAG execution, ephemeral workspace coordinator, and test runner (`SPEC.md` 2.2, 5.4).

use std::path::{Path, PathBuf};
use std::time::Duration;

use crate::adapter::{
    ConfigId, SavedDisk, SnapshotHash, UnitId, WorkExplanationRecord, WorkspaceTrust,
};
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

/// Key deduplicating matching active requests inside the workspace coordinator (`SPEC.md` 4.3, 7.4).
#[derive(Clone, Debug, PartialEq, Eq, Hash)]
pub struct CoordinatorKey {
    /// Saved-disk workspace snapshot identity.
    pub snapshot: SavedDisk,
    /// Effective build configuration identity.
    pub config_id: ConfigId,
    /// Trust state governing external execution during the request.
    pub trust: WorkspaceTrust,
    /// Whether the request only checks metadata and diagnostics without linking artifacts.
    pub check_only: bool,
    /// Hash of requested targets and output kinds.
    pub requested_outputs_hash: SnapshotHash,
}

/// Client handle connected to an ephemeral per-workspace coordinator process (`SPEC.md` 4.3).
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct CoordinatorClient {
    workspace_root: PathBuf,
}

impl CoordinatorClient {
    /// Connects to a live workspace coordinator or starts one if none is running.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Unimplemented`] until Wave 2 implements the coordinator.
    pub fn connect_or_start(_workspace_root: &Path) -> Result<Self, CrabinaryError> {
        Err(CrabinaryError::Unimplemented(
            "execution::CoordinatorClient::connect_or_start",
        ))
    }

    /// Returns the canonical workspace root associated with this coordinator client.
    #[must_use]
    pub fn workspace_root(&self) -> &Path {
        &self.workspace_root
    }

    /// Subscribes to an active matching check or build task or starts a new one.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Unimplemented`] until Wave 2 implements the coordinator.
    pub fn subscribe_check(
        &self,
        _key: CoordinatorKey,
        _args: &[String],
    ) -> Result<CoordinatorSubscription, CrabinaryError> {
        Err(CrabinaryError::Unimplemented(
            "execution::CoordinatorClient::subscribe_check",
        ))
    }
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
    /// Polls for completion of the subscribed task up to `timeout`.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::Unimplemented`] until Wave 2 implements the coordinator.
    pub fn poll_result(
        &mut self,
        _timeout: Duration,
    ) -> Result<Option<CliOutcome>, CrabinaryError> {
        Err(CrabinaryError::Unimplemented(
            "execution::CoordinatorSubscription::poll_result",
        ))
    }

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
