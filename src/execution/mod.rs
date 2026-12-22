//! Cargo-integrated DAG execution, ephemeral workspace coordinator, and test runner (`SPEC.md` 2.2, 5.4).

mod coordinator;
mod dag;
mod editor;
mod generator;
mod inputs;
mod json_out;
mod permit;
mod policy;
mod projection;
mod relink;
mod stored;
mod test_runner;
#[cfg(test)]
mod tests;

use std::fs::File;
use std::io::{ErrorKind, Write};
use std::path::{Path, PathBuf};
use std::time::Duration;

use json_out::{object, to_line};

use crate::adapter::{ConfigId, SavedDisk, SnapshotHash, WorkExplanationRecord, WorkspaceTrust};
use crate::cache::{GenerationStore, default_store_dir};
use crate::error::CrabinaryError;
pub use coordinator::{CoordinatorClient, CoordinatorSubscription, run_coordinator};
pub(crate) use editor::{AnalysisPurpose, editor_files, editor_inputs};
pub use inputs::coordinator_target;
pub use inputs::workspace_root_for;
pub use relink::capture_link;

type Result<T, E = CrabinaryError> = std::result::Result<T, E>;

fn invalid(detail: impl Into<String>) -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "execution",
        detail: detail.into(),
    }
}

fn io(e: std::io::Error) -> CrabinaryError {
    CrabinaryError::io("execution", e)
}

fn text(path: &Path) -> Result<&str> {
    path.to_str()
        .ok_or_else(|| invalid(format!("path is not UTF-8: {}", path.display())))
}

pub(crate) fn acquire_work_permit() -> Result<impl Drop> {
    let pool = permit::PermitPool::host(inputs::default_jobs()?)?;
    Ok(std::mem::DropGuard::new((pool.acquire()?, pool), drop))
}

fn job_limit(jobs: usize, meminfo: &str) -> usize {
    let available = meminfo.lines().find_map(|line| {
        line.strip_prefix("MemAvailable:")?
            .split_whitespace()
            .next()?
            .parse::<usize>()
            .ok()
    });
    available.map_or(jobs, |kb| jobs.min((kb / (512 * 1024)).max(1)))
}

pub(super) fn is_json_format(format: &str) -> bool {
    matches!(
        format,
        "json"
            | "json-render-diagnostics"
            | "json-diagnostic-short"
            | "json-diagnostic-rendered-ansi"
    )
}

fn explain_file_exists(path: &str) -> CrabinaryError {
    invalid(format!("explain file already exists: {path}"))
}

fn open_explain_file(path: &str) -> Result<File> {
    match File::create_new(path) {
        Ok(file) => Ok(file),
        Err(err) if err.kind() == ErrorKind::AlreadyExists => Err(explain_file_exists(path)),
        Err(err) => Err(io(err)),
    }
}

fn explanation_json(record: &WorkExplanationRecord) -> String {
    let nanos = |time: Duration| u64::try_from(time.as_nanos()).unwrap_or(u64::MAX);
    to_line(&object([
        ("request_id", record.request_id.into()),
        ("unit_id", record.unit_id.0.to_string().into()),
        ("stage", record.stage.clone().into()),
        (
            "first_changed_input",
            record.first_changed_input.clone().into(),
        ),
        ("change_path", record.change_path.clone().into()),
        ("decision", format!("{:?}", record.decision).into()),
        (
            "fallback",
            record.fallback.map(|reason| format!("{reason:?}")).into(),
        ),
        ("cpu_time_ns", nanos(record.cpu_time).into()),
        ("elapsed_time_ns", nanos(record.elapsed_time).into()),
        ("additional_bytes", record.additional_bytes.into()),
    ]))
}

fn emit_explanations(
    options: &inputs::Options<'_>,
    explanations: &[WorkExplanationRecord],
) -> Result<()> {
    let mut file = options.explain_file.map(open_explain_file).transpose()?;
    if options.explain.is_none() && file.is_none() {
        return Ok(());
    }
    let human = options.explain.is_some();
    let full = matches!(options.explain, Some(inputs::ExplainMode::Full));
    for record in explanations {
        if human {
            let summary = record.first_cause_summary();
            if full {
                eprintln!("{summary} change_path={}", record.change_path.join(" -> "));
            } else {
                eprintln!("{summary}");
            }
        }
        if let Some(target) = file.as_mut() {
            let line = explanation_json(record);
            writeln!(target, "{line}").map_err(io)?;
        }
    }
    if let Some(target) = file.as_mut() {
        target.flush().map_err(io)?;
    }
    Ok(())
}

fn present_cli_result(
    options: &inputs::Options<'_>,
    result: Result<CliOutcome>,
    output: &str,
    messages: &[u8],
) -> Result<CliOutcome> {
    std::io::stderr().write_all(messages).map_err(io)?;
    if !output.is_empty() {
        std::io::stdout().write_all(output.as_bytes()).map_err(io)?;
    }
    let outcome = result?;
    emit_explanations(options, &outcome.explanations)?;
    Ok(outcome)
}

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

/// Computes the saved-workspace identity shared by editor and CLI subscriptions.
///
/// # Errors
/// Rejects untrusted requests and unreadable or invalid workspace inputs.
pub fn coordinator_key(request: &CliRequest) -> Result<CoordinatorKey> {
    inputs::Options::parse(request)?.key(request)
}

/// Executes a saved-disk request. Run and test processes belong to the caller, not the shared task.
///
/// # Errors
/// Returns discovery, trust, cache or process errors. Compiler and harness failures return status 101.
pub fn execute_cli_command(
    request: &CliRequest,
) -> std::result::Result<CliOutcome, CrabinaryError> {
    let options = inputs::Options::parse(request)?;
    let store = GenerationStore::open(default_store_dir()?)?;
    let policy = policy::AdmittedPolicy::new(
        &store,
        request,
        options.config_id(request, std::env::vars_os()),
    )?;
    let machine = is_json_format(options.format);
    if let Some(path) = options.explain_file {
        match std::fs::symlink_metadata(path) {
            Ok(_) => return Err(explain_file_exists(path)),
            Err(err) if err.kind() == ErrorKind::NotFound => {}
            Err(err) => return Err(io(err)),
        }
    }
    let handoff = match request.command {
        CliCommand::Check | CliCommand::Build => permit::Handoff::for_runner_subtree(),
        CliCommand::Test if options.no_run() => permit::Handoff::for_runner_subtree(),
        _ => None,
    };
    if handoff.is_none()
        && (request.command == CliCommand::Check
            || request.command == CliCommand::Build && !machine)
    {
        let key = options.key(request)?;
        let mut frame = Vec::new();
        let shared = CoordinatorClient::connect_or_start(&options.root).and_then(|client| {
            client.subscribe_at(key, &request.args, &request.workspace_root, options.jobs)
        });
        match shared {
            Ok(sub) => {
                let (outcome, output, messages) = sub.wait_terminal(&mut frame)?;
                let stdout = if machine { output.as_ref() } else { "" };
                return present_cli_result(&options, Ok(outcome), stdout, messages);
            }
            Err(err @ CrabinaryError::Process { .. }) => return Err(err),
            Err(err) => eprintln!("crabinary: coordinator unavailable ({err}); building directly"),
        }
    }
    let mut messages = Vec::new();
    let mut output = String::new();
    let result = dag::execute_with_output(
        request,
        &options,
        policy,
        handoff,
        &mut messages,
        &mut output,
    );
    present_cli_result(&options, result, &output, &messages)
}
