use std::collections::{BTreeMap, HashSet};
use std::io::{self, Write};
use std::ops::Range;
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Duration;

use serde::Deserialize;

use super::protocol::{contained, invalid};
use super::responses::CompilerInputs;
use super::workers::{ACTION_CONTROLS, authorize, command, rustc_arguments};
use crate::adapter::{
    AdapterDiagnostic, ExternalWorkerRequest, ExternalWorkerResponse, InspectOverlayRequest,
    OverlayQuery, SavedDisk, SnapshotHash, TrustGrant, WorkspaceTextEdit, WorkspaceTrust,
};
use crate::codegen_policy::AdapterClient;
use crate::error::CrabinaryError;
use crate::execution::{
    AnalysisPurpose, CliCommand, CliRequest, CoordinatorClient, coordinator_target,
};
use crate::wire::{DEFAULT_MAX_FRAME_BYTES, WireReader, WireWriter, read_frame, write_frame};
type Environment = BTreeMap<String, String>;

pub(super) const TRUSTED_ROOT: &str = "CRABINARY_LSP_TRUSTED_ROOT";
pub(super) const CHECK: u8 = 4;
pub(super) const ACTIONS: u8 = 5;

fn check(root: &Path, trust: WorkspaceTrust) -> Result<ExternalWorkerResponse, CrabinaryError> {
    let request = CliRequest {
        command: CliCommand::Check,
        workspace_root: root.to_owned(),
        args: Vec::new(),
        trust,
    };
    let (workspace, key) = coordinator_target(&request)?;
    let client = CoordinatorClient::connect_or_start(&workspace)?;
    let mut subscription = client.subscribe_request(key, &request)?;
    if let Some((exit_code, stdout)) = subscription.poll_editor_result(Duration::from_secs(55))? {
        return Ok(ExternalWorkerResponse::BuildScriptRan {
            exit_code,
            stdout,
            stderr: String::new(),
        });
    }
    subscription.cancel()?;
    Err(CrabinaryError::Cancelled)
}

fn run_tool(command: &mut Command, text: &str) -> Result<std::process::Output, CrabinaryError> {
    let _permit = crate::execution::acquire_work_permit()?;
    let mut child = command
        .env_remove(TRUSTED_ROOT)
        .stdin(Stdio::piped())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|e| CrabinaryError::io("start editor tool", e))?;
    let mut stdin = child.stdin.take().ok_or_else(invalid)?;
    std::thread::scope(|scope| {
        let input = scope.spawn(move || stdin.write_all(text.as_bytes()));
        let output = child
            .wait_with_output()
            .map_err(|e| CrabinaryError::io("wait for editor tool", e))?;
        input
            .join()
            .map_err(|_| invalid())?
            .map_err(|e| CrabinaryError::io("send editor tool input", e))?;
        Ok(output)
    })
}

fn format(
    root: &Path,
    tool: Option<&str>,
    edition: &str,
    text: &str,
) -> Result<ExternalWorkerResponse, CrabinaryError> {
    let output = run_tool(
        Command::new(tool.unwrap_or("rustfmt"))
            .current_dir(root)
            .args(["--edition", edition, "--emit", "stdout"])
            .stdout(Stdio::piped()),
        text,
    )?;
    Ok(ExternalWorkerResponse::Formatted {
        exit_code: output.status.code().unwrap_or(1),
        formatted_text: String::from_utf8(output.stdout).map_err(|_| invalid())?,
        stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
    })
}

fn inspect(
    root: &Path,
    file: &Path,
    text: &str,
    trust: &WorkspaceTrust,
    args: &[String],
    environment: &Environment,
) -> Result<(CompilerInputs, Vec<u8>), CrabinaryError> {
    let mut bytes = Vec::new();
    let request = InspectOverlayRequest {
        session_id: 1,
        request_id: 1,
        document_generation: 1,
        base: SavedDisk(SnapshotHash::ZERO),
        overlay_hash: SnapshotHash::hash_bytes(text.as_bytes()),
        document_path: file.to_str().ok_or_else(invalid)?,
        document_version: 1,
        document_text: text,
        workspace_root: root.to_str().ok_or_else(invalid)?,
        trusted: trust.is_trusted(),
        rustc_args: rustc_arguments(args, environment, ACTION_CONTROLS, &mut bytes)?,
        query: OverlayQuery::SemanticDiagnostics,
    };
    let mut compiler = command(super::WorkerRole::Semantic)?;
    compiler.envs(environment).env_remove(TRUSTED_ROOT);
    let bin = PathBuf::from(compiler.get_program());
    let _permit = crate::execution::acquire_work_permit()?;
    let mut client = AdapterClient::spawn_command(&bin, &mut compiler)?;
    let mut reply = client.inspect_overlay(&request)?;
    client.shutdown()?;
    let inputs = CompilerInputs::decode(&mut reply.payload)?;
    Ok((inputs, reply.payload))
}

fn accepted_aliases<'a>(
    inputs: &'a CompilerInputs,
    file: &Path,
    file_name: &'a str,
    expected: SnapshotHash,
) -> (bool, Vec<&'a str>) {
    let aliases = inputs.content_aliases(file, expected);
    let has_content = !aliases.is_empty();
    let mut accepted: Vec<&'a str> = aliases.iter().filter_map(|alias| alias.to_str()).collect();
    if !accepted.contains(&file_name) {
        accepted.push(file_name);
    }
    (has_content, accepted)
}

type ErrorSignature = (Option<String>, String, String);
type ErrorCounts = BTreeMap<ErrorSignature, usize>;

struct InvocationEvidence<'a> {
    args: &'a [String],
    environment: &'a Environment,
    errors: ErrorCounts,
}

struct ActionContext<'a> {
    root: &'a Path,
    file: &'a Path,
    file_name: &'a str,
    text: &'a str,
    trust: &'a WorkspaceTrust,
    selection: Range<u32>,
    expected: SnapshotHash,
}

impl ActionContext<'_> {
    fn actions_by_line(
        &self,
        inputs: &CompilerInputs,
        payload_text: &str,
    ) -> Result<Vec<Vec<Action>>, CrabinaryError> {
        let (_, accepted) = accepted_aliases(inputs, self.file, self.file_name, self.expected);
        payload_text
            .lines()
            .map(|line| {
                if line.is_empty() {
                    Err(invalid())
                } else {
                    action_edits_for(
                        line,
                        self.file_name,
                        &accepted,
                        self.text,
                        self.selection.clone(),
                    )
                }
            })
            .collect()
    }

    fn intersect_variant<'ev>(
        &self,
        common: &mut HashSet<Action>,
        aggregate: &mut CompilerInputs,
        args: &'ev [String],
        environment: &'ev Environment,
        evidence: &mut Vec<InvocationEvidence<'ev>>,
    ) -> Result<(), CrabinaryError> {
        self.intersect_candidate(common, aggregate, args, environment, evidence, true)
    }

    fn intersect_owner<'ev>(
        &self,
        common: &mut HashSet<Action>,
        aggregate: &mut CompilerInputs,
        args: &'ev [String],
        environment: &'ev Environment,
        evidence: &mut Vec<InvocationEvidence<'ev>>,
    ) -> Result<(), CrabinaryError> {
        self.intersect_candidate(common, aggregate, args, environment, evidence, false)
    }

    fn intersect_candidate<'ev>(
        &self,
        common: &mut HashSet<Action>,
        aggregate: &mut CompilerInputs,
        args: &'ev [String],
        environment: &'ev Environment,
        evidence: &mut Vec<InvocationEvidence<'ev>>,
        withhold_on_wrong_content: bool,
    ) -> Result<(), CrabinaryError> {
        let (candidate_inputs, candidate_payload) = inspect(
            self.root,
            self.file,
            self.text,
            self.trust,
            args,
            environment,
        )?;
        let (has_content, actions, errors, has_file_diagnostic) = {
            let (has_content, accepted) =
                accepted_aliases(&candidate_inputs, self.file, self.file_name, self.expected);
            if has_content {
                let payload_text =
                    std::str::from_utf8(&candidate_payload).map_err(|_| invalid())?;
                let actions: HashSet<Action> = action_edits_for(
                    payload_text,
                    self.file_name,
                    &accepted,
                    self.text,
                    self.selection.clone(),
                )?
                .into_iter()
                .collect();
                let errors = error_counts(payload_text, &accepted, self.file_name)?;
                let has_file_diagnostic =
                    payload_has_file_diagnostic(payload_text, &accepted, self.file_name)?;
                (has_content, actions, Some(errors), has_file_diagnostic)
            } else {
                (has_content, HashSet::new(), None, false)
            }
        };
        let wrong_content = !has_content
            && withhold_on_wrong_content
            && match std::fs::read(self.file) {
                Ok(bytes) => {
                    accepted_aliases(
                        &candidate_inputs,
                        self.file,
                        self.file_name,
                        SnapshotHash::hash_bytes(&bytes),
                    )
                    .0
                }
                Err(_) => true,
            };
        aggregate.extend(candidate_inputs);
        if let Some(errors) = errors {
            evidence.push(InvocationEvidence {
                args,
                environment,
                errors,
            });
        }
        if has_content && has_file_diagnostic {
            common.retain(|action| actions.contains(action));
        } else if withhold_on_wrong_content && wrong_content {
            common.clear();
        }
        Ok(())
    }

    fn breaks_another_context(
        &self,
        action: &Action,
        evidence: &[InvocationEvidence<'_>],
        cache: &mut BTreeMap<SnapshotHash, bool>,
    ) -> bool {
        if action.1.iter().any(|edit| {
            edit.file != self.file_name || edit.expected_file_hash != Some(self.expected)
        }) {
            return true;
        }
        let Some(edited) = applied_text(self.text, &action.1) else {
            return true;
        };
        if edited == self.text {
            return false;
        }
        let edited_hash = SnapshotHash::hash_bytes(edited.as_bytes());
        if let Some(&verdict) = cache.get(&edited_hash) {
            return verdict;
        }
        let mut verdict = false;
        for invocation in evidence {
            let edited_errors = inspect(
                self.root,
                self.file,
                &edited,
                self.trust,
                invocation.args,
                invocation.environment,
            )
            .and_then(|(edited_inputs, edited_payload)| {
                let payload_text = std::str::from_utf8(&edited_payload).map_err(|_| invalid())?;
                let (has_content, accepted) =
                    accepted_aliases(&edited_inputs, self.file, self.file_name, edited_hash);
                if !has_content {
                    return Err(invalid());
                }
                error_counts(payload_text, &accepted, self.file_name)
            });
            let Ok(edited_errors) = edited_errors else {
                verdict = true;
                break;
            };
            if edited_errors.iter().any(|(signature, count)| {
                *count > invocation.errors.get(signature).copied().unwrap_or(0)
            }) {
                verdict = true;
                break;
            }
        }
        cache.insert(edited_hash, verdict);
        verdict
    }
}

fn retained_payload(
    payload_text: &str,
    line_actions: &[Vec<Action>],
    common: &HashSet<Action>,
) -> Vec<u8> {
    let mut retained = Vec::new();
    for (line, actions) in payload_text.lines().zip(line_actions) {
        if !actions.is_empty() && actions.iter().all(|action| common.contains(action)) {
            retained.extend_from_slice(line.as_bytes());
            retained.push(b'\n');
        }
    }
    retained
}

fn payload_has_file_diagnostic(
    payload_text: &str,
    accepted: &[&str],
    file_name: &str,
) -> Result<bool, CrabinaryError> {
    for line in payload_text.lines() {
        if line.is_empty() {
            continue;
        }
        let diagnostic: CompilerDiagnostic = sonic_rs::from_str(line).map_err(|_| invalid())?;
        if diagnostic.spans.iter().any(|span| {
            span.is_primary
                && (span.file_name == file_name || accepted.contains(&span.file_name.as_str()))
        }) {
            return Ok(true);
        }
    }
    Ok(false)
}

fn error_counts(
    payload_text: &str,
    accepted: &[&str],
    file_name: &str,
) -> Result<ErrorCounts, CrabinaryError> {
    let mut counts = ErrorCounts::new();
    for line in payload_text.lines() {
        if line.is_empty() {
            continue;
        }
        let diagnostic: CompilerDiagnostic = sonic_rs::from_str(line).map_err(|_| invalid())?;
        if !diagnostic.level.starts_with("error") {
            continue;
        }
        let span = diagnostic
            .spans
            .iter()
            .find(|span| span.is_primary)
            .or(diagnostic.spans.first());
        let document = span.is_some_and(|span| {
            span.file_name == file_name || accepted.contains(&span.file_name.as_str())
        });
        let file = if document {
            String::new()
        } else {
            span.map_or_else(String::new, |span| span.file_name.clone())
        };
        let signature: ErrorSignature = (
            diagnostic.code.map(|code| code.code),
            diagnostic.message,
            file,
        );
        *counts.entry(signature).or_insert(0) += 1;
    }
    Ok(counts)
}

fn applied_text(text: &str, edits: &[WorkspaceTextEdit]) -> Option<String> {
    let mut sorted: Vec<&WorkspaceTextEdit> = edits.iter().collect();
    sorted.sort_by_key(|edit| (edit.byte_start, edit.byte_end));
    let mut result = String::new();
    let mut cursor = 0usize;
    for edit in sorted {
        let start = usize::try_from(edit.byte_start).ok()?;
        let end = usize::try_from(edit.byte_end).ok()?;
        if start < cursor || end < start {
            return None;
        }
        text.get(start..end)?;
        result.push_str(text.get(cursor..start)?);
        result.push_str(&edit.new_text);
        cursor = end;
    }
    result.push_str(text.get(cursor..)?);
    Some(result)
}

fn suggestions(
    root: &Path,
    file: &Path,
    text: &str,
    trust: &WorkspaceTrust,
) -> Result<(CompilerInputs, Vec<u8>), CrabinaryError> {
    let (args, scope) =
        crate::execution::editor_inputs(root, file, trust, AnalysisPurpose::Actions)?;
    let (mut inputs, payload) = inspect(root, file, text, trust, &args, &scope.environment)?;
    if !scope.metadata_matches(|path, hash| {
        inputs.record(path, hash);
        true
    }) {
        return Err(invalid());
    }
    if scope.withhold_actions {
        return Ok((inputs, Vec::new()));
    }
    let file_name = file.to_str().ok_or_else(invalid)?;
    let context = ActionContext {
        root,
        file,
        file_name,
        text,
        trust,
        selection: 0..u32::try_from(text.len()).map_err(|_| invalid())?,
        expected: SnapshotHash::hash_bytes(text.as_bytes()),
    };
    let (has_content, _) = accepted_aliases(&inputs, file, file_name, context.expected);
    if !has_content {
        let wrong_content = match std::fs::read(file) {
            Ok(bytes) => {
                accepted_aliases(&inputs, file, file_name, SnapshotHash::hash_bytes(&bytes)).0
            }
            Err(_) => true,
        };
        if wrong_content {
            return Ok((inputs, Vec::new()));
        }
    }
    let payload_text = std::str::from_utf8(&payload).map_err(|_| invalid())?;
    let line_actions = context.actions_by_line(&inputs, payload_text)?;
    let mut common: HashSet<Action> = line_actions.iter().flatten().cloned().collect();
    if common.is_empty() {
        return Ok((inputs, payload));
    }
    let (_, accepted) = accepted_aliases(&inputs, file, file_name, context.expected);
    let mut evidence = vec![InvocationEvidence {
        args: &args,
        environment: &scope.environment,
        errors: error_counts(payload_text, &accepted, file_name)?,
    }];
    for args in &scope.variants {
        if common.is_empty() {
            break;
        }
        context.intersect_variant(
            &mut common,
            &mut inputs,
            args,
            &scope.environment,
            &mut evidence,
        )?;
    }
    for (args, environment) in &scope.owners {
        if common.is_empty() {
            break;
        }
        context.intersect_owner(&mut common, &mut inputs, args, environment, &mut evidence)?;
    }
    let mut rejected = HashSet::new();
    let mut cache: BTreeMap<SnapshotHash, bool> = BTreeMap::new();
    for action in &common {
        if context.breaks_another_context(action, &evidence, &mut cache) {
            rejected.insert(action.clone());
        }
    }
    common.retain(|action| !rejected.contains(action));
    Ok((
        inputs,
        retained_payload(payload_text, &line_actions, &common),
    ))
}

fn authorized_root<'a>(trust: &'a WorkspaceTrust, file: &Path) -> Result<&'a Path, CrabinaryError> {
    let root = trust
        .grant()
        .map(|grant| grant.workspace_root.as_path())
        .ok_or_else(|| CrabinaryError::TrustDenied {
            workspace: file.parent().map_or_else(PathBuf::new, Path::to_path_buf),
            operation: "external editor operation",
        })?;
    authorize(trust, root)?;
    if !contained(root, file) {
        return Err(invalid());
    }
    Ok(root)
}

fn action_response(
    frame: &[u8],
    trust: &WorkspaceTrust,
    tx: &mut Vec<u8>,
) -> Result<(), CrabinaryError> {
    let mut reader = WireReader::new(frame);
    let file = Path::new(reader.read_str()?);
    let text = reader.read_str()?;
    reader.finish()?;
    let root = authorized_root(trust, file)?;
    let (inputs, suggestions) = suggestions(root, file, text, trust)?;
    let mut writer = WireWriter::clear(tx);
    inputs.encode(&mut writer)?;
    writer.write_raw(&suggestions);
    Ok(())
}

fn operation(
    frame: &[u8],
    trust: &WorkspaceTrust,
) -> Result<ExternalWorkerResponse, CrabinaryError> {
    let mut reader = WireReader::new(frame);
    if frame.first() == Some(&CHECK) {
        reader.read_u8()?;
        let file = Path::new(reader.read_str()?);
        reader.finish()?;
        return check(authorized_root(trust, file)?, trust.clone());
    }
    let request = ExternalWorkerRequest::decode(&mut reader)?;
    reader.finish()?;
    match request {
        ExternalWorkerRequest::Shutdown => Ok(ExternalWorkerResponse::ShutdownAck),
        ExternalWorkerRequest::Format {
            workspace_root,
            document_path,
            document_text,
            edition,
            rustfmt_path,
        } => {
            let root = Path::new(workspace_root);
            authorize(trust, root)?;
            if !contained(root, Path::new(document_path)) {
                return Err(invalid());
            }
            format(root, rustfmt_path, edition, document_text)
        }
        ExternalWorkerRequest::RunBuildScript {
            workspace_root,
            package_name,
            binary_path,
            out_dir,
            env_pairs,
        } => {
            let root = Path::new(workspace_root);
            authorize(trust, root)?;
            if !trust.grant().is_some_and(TrustGrant::allows_build_scripts) {
                return Err(CrabinaryError::TrustDenied {
                    workspace: root.to_owned(),
                    operation: "build script",
                });
            }
            let mut command = Command::new(binary_path);
            let mut pairs = env_pairs.iter();
            while let Some(key) = pairs.next() {
                command.env(key, pairs.next().ok_or_else(invalid)?);
            }
            let _permit = crate::execution::acquire_work_permit()?;
            let output = command
                .current_dir(root)
                .env("CARGO_PKG_NAME", package_name)
                .env("OUT_DIR", out_dir)
                .env_remove(TRUSTED_ROOT)
                .stdin(Stdio::null())
                .output()
                .map_err(|e| CrabinaryError::io("execute build script", e))?;
            Ok(ExternalWorkerResponse::BuildScriptRan {
                exit_code: output.status.code().unwrap_or(1),
                stdout: String::from_utf8_lossy(&output.stdout).into_owned(),
                stderr: String::from_utf8_lossy(&output.stderr).into_owned(),
            })
        }
        ExternalWorkerRequest::ExpandProcMacro { workspace_root, .. } => {
            authorize(trust, Path::new(workspace_root))?;
            Err(CrabinaryError::Unsupported {
                feature: "standalone macro expansion",
                detail: "requires compiler context".into(),
            })
        }
    }
}

#[derive(Deserialize)]
#[serde(tag = "reason")]
enum CargoMessage {
    #[serde(rename = "compiler-message")]
    Compiler { message: CompilerDiagnostic },
    #[serde(other)]
    Other,
}

#[derive(Deserialize)]
struct CompilerDiagnostic {
    level: String,
    code: Option<DiagnosticCode>,
    message: String,
    spans: Vec<CompilerSpan>,
    children: Vec<Self>,
}

#[derive(Deserialize)]
struct DiagnosticCode {
    code: String,
}

#[derive(Deserialize)]
struct CompilerSpan {
    file_name: String,
    byte_start: u32,
    byte_end: u32,
    is_primary: bool,
    suggested_replacement: Option<String>,
    suggestion_applicability: Option<String>,
    expansion: Option<serde::de::IgnoredAny>,
}

pub(super) fn saved_diagnostics(
    exit_code: i32,
    output: &str,
    file: &Path,
) -> Result<Option<Vec<AdapterDiagnostic>>, CrabinaryError> {
    let mut items = Vec::new();
    let mut covered = false;
    let mut compiler_error = false;
    for line in output.lines() {
        let CargoMessage::Compiler { message } = sonic_rs::from_str(line).map_err(|_| invalid())?
        else {
            continue;
        };
        let severity = match message.level.as_str() {
            "error" => {
                compiler_error = true;
                1
            }
            "warning" => 2,
            "note" => 3,
            "help" => 4,
            _ => continue,
        };
        for span in message.spans {
            if Path::new(&span.file_name) != file {
                continue;
            }
            covered = true;
            if !span.is_primary {
                continue;
            }
            items.push(AdapterDiagnostic {
                code: message.code.as_ref().map(|code| code.code.clone()),
                severity,
                message: message.message.clone(),
                file: span.file_name,
                byte_start: span.byte_start,
                byte_end: span.byte_end,
            });
        }
    }
    if exit_code != 0 && !compiler_error {
        return Err(invalid());
    }
    Ok(covered.then_some(items))
}

type Action = (String, Vec<WorkspaceTextEdit>);

impl CompilerSpan {
    fn edit(
        self,
        origin: &str,
        file: &str,
        text: &str,
        digest: SnapshotHash,
    ) -> Option<WorkspaceTextEdit> {
        if self.suggestion_applicability.as_deref() != Some("MachineApplicable")
            || self.file_name != origin
            || self.expansion.is_some()
        {
            return None;
        }
        text.get(usize::try_from(self.byte_start).ok()?..usize::try_from(self.byte_end).ok()?)?;
        Some(WorkspaceTextEdit {
            file: file.to_owned(),
            expected_file_hash: Some(digest),
            byte_start: self.byte_start,
            byte_end: self.byte_end,
            new_text: self.suggested_replacement?,
        })
    }
}

pub(super) fn action_edits(
    output: &str,
    file: &str,
    text: &str,
    selection: Range<u32>,
) -> Result<Vec<Action>, CrabinaryError> {
    action_edits_for(output, file, &[file], text, selection)
}

fn action_edits_for(
    output: &str,
    file: &str,
    accepted: &[&str],
    text: &str,
    selection: Range<u32>,
) -> Result<Vec<Action>, CrabinaryError> {
    let mut actions = Vec::new();
    let digest = SnapshotHash::hash_bytes(text.as_bytes());
    for line in output.lines() {
        let diagnostic: CompilerDiagnostic = sonic_rs::from_str(line).map_err(|_| invalid())?;
        let Some(primary) = diagnostic.spans.iter().find(|span| {
            span.is_primary
                && (span.file_name == "<anon>" || accepted.contains(&span.file_name.as_str()))
                && span.expansion.is_none()
                && span.byte_start <= selection.end
                && selection.start <= span.byte_end
        }) else {
            continue;
        };
        for child in diagnostic.children {
            if child.spans.is_empty() {
                continue;
            }
            let edits = child
                .spans
                .into_iter()
                .map(|span| span.edit(&primary.file_name, file, text, digest));
            if let Some(edits) = edits.collect::<Option<Vec<_>>>() {
                actions.push((child.message, edits));
            }
        }
    }
    Ok(actions)
}

pub(super) fn run() -> Result<(), CrabinaryError> {
    let trust = std::env::var_os(TRUSTED_ROOT)
        .map(PathBuf::from)
        .filter(|root| root.is_absolute())
        .map_or(WorkspaceTrust::Untrusted, |root| {
            WorkspaceTrust::Trusted(TrustGrant::full(root))
        });
    let mut input = io::stdin().lock();
    let mut output = io::stdout().lock();
    let mut rx = Vec::new();
    let mut tx = Vec::new();
    while let Some(frame) = read_frame(&mut input, &mut rx, DEFAULT_MAX_FRAME_BYTES)? {
        let result = if let Some(payload) = frame.strip_prefix(&[ACTIONS]) {
            match action_response(payload, &trust, &mut tx) {
                Ok(()) => {
                    write_frame(&mut output, &tx)?;
                    continue;
                }
                Err(err) => Err(err),
            }
        } else {
            operation(frame, &trust)
        };
        let response = result.unwrap_or_else(|err| ExternalWorkerResponse::Error {
            code: if matches!(err, CrabinaryError::TrustDenied { .. }) {
                403
            } else {
                500
            },
            message: "external operation unavailable or denied".into(),
        });
        response.encode(&mut WireWriter::clear(&mut tx))?;
        write_frame(&mut output, &tx)?;
        if matches!(response, ExternalWorkerResponse::ShutdownAck) {
            break;
        }
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::wire::StrListView;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::atomic::{AtomicU64, Ordering};

    type Test = Result<(), Box<dyn std::error::Error>>;

    struct Scratch(PathBuf);

    impl Scratch {
        fn new(name: &str) -> std::io::Result<Self> {
            static SEQ: AtomicU64 = AtomicU64::new(0);
            let path = std::env::temp_dir().join(format!(
                "crabinary-external-{name}-{}-{}",
                std::process::id(),
                SEQ.fetch_add(1, Ordering::Relaxed)
            ));
            std::fs::create_dir_all(&path)?;
            Ok(Self(path))
        }

        fn dir(&self) -> &Path {
            &self.0
        }
    }

    impl Drop for Scratch {
        fn drop(&mut self) {
            let _ = std::fs::remove_dir_all(&self.0);
        }
    }

    fn full(root: &Path) -> WorkspaceTrust {
        WorkspaceTrust::Trusted(TrustGrant::full(root.to_owned()))
    }

    fn script(path: &Path, sentinel: &Path) -> std::io::Result<()> {
        static SEQ: AtomicU64 = AtomicU64::new(0);
        let parent = path
            .parent()
            .ok_or_else(|| io::Error::other("script path has no parent directory"))?;
        let name = path
            .file_name()
            .and_then(|name| name.to_str())
            .ok_or_else(|| io::Error::other("script path has no file name"))?;
        let pid = std::process::id();
        let seq = SEQ.fetch_add(1, Ordering::Relaxed);
        let tmp = parent.join(format!(".{name}.{pid}.{seq}.tmp"));
        let result = (|| -> std::io::Result<()> {
            std::fs::write(
                &tmp,
                format!("#!/bin/sh\ntouch \"{}\"\n", sentinel.display()),
            )?;
            let status = Command::new("/usr/bin/install")
                .args(["-m", "0755"])
                .arg(&tmp)
                .arg(path)
                .status()?;
            if !status.success() {
                return Err(io::Error::other(format!(
                    "/usr/bin/install exited with {status}"
                )));
            }
            Ok(())
        })();
        let _ = std::fs::remove_file(&tmp);
        result
    }

    fn format_frame(root: &Path, document: &Path, tool: &Path) -> Result<Vec<u8>, CrabinaryError> {
        let mut frame = Vec::new();
        ExternalWorkerRequest::Format {
            workspace_root: root.to_str().ok_or_else(invalid)?,
            document_path: document.to_str().ok_or_else(invalid)?,
            document_text: "fn main() {}\n",
            edition: "2024",
            rustfmt_path: tool.to_str(),
        }
        .encode(&mut WireWriter::clear(&mut frame))?;
        Ok(frame)
    }

    fn build_script_frame(
        root: &Path,
        binary: &Path,
        out_dir: &Path,
    ) -> Result<Vec<u8>, CrabinaryError> {
        let mut frame = Vec::new();
        ExternalWorkerRequest::RunBuildScript {
            workspace_root: root.to_str().ok_or_else(invalid)?,
            package_name: "probe",
            binary_path: binary.to_str().ok_or_else(invalid)?,
            out_dir: out_dir.to_str().ok_or_else(invalid)?,
            env_pairs: StrListView::EMPTY,
        }
        .encode(&mut WireWriter::clear(&mut frame))?;
        Ok(frame)
    }

    fn check_frame(document: &Path) -> Result<Vec<u8>, CrabinaryError> {
        let mut frame = Vec::new();
        let mut writer = WireWriter::clear(&mut frame);
        writer.write_u8(CHECK);
        writer.write_str(document.to_str().ok_or_else(invalid)?)?;
        Ok(frame)
    }

    #[test]
    fn saved_compiler_errors_are_filtered_by_primary_document_not_exit_status() -> Test {
        let record = r#"{"reason":"compiler-message","message":{"message":"mismatched types","code":{"code":"E0308"},"level":"error","spans":[{"file_name":"/probe/lib.rs","byte_start":18,"byte_end":23,"is_primary":true},{"file_name":"/probe/child.rs","byte_start":4,"byte_end":7,"is_primary":false}],"children":[]}}"#;
        let matching = saved_diagnostics(101, record, Path::new("/probe/lib.rs"))?
            .ok_or("missing primary document coverage")?;
        assert_eq!(
            matching,
            [AdapterDiagnostic {
                message: "mismatched types".into(),
                severity: 1,
                code: Some("E0308".into()),
                file: "/probe/lib.rs".into(),
                byte_start: 18,
                byte_end: 23,
            }]
        );
        assert_eq!(
            saved_diagnostics(101, record, Path::new("/probe/child.rs"))?
                .ok_or("missing secondary document coverage")?,
            []
        );
        let excluded = Path::new("/probe/tests/broken.rs");
        assert_eq!(saved_diagnostics(101, record, excluded)?, None);
        assert_eq!(saved_diagnostics(0, "", excluded)?, None);
        assert!(saved_diagnostics(101, "", Path::new("/probe/lib.rs")).is_err());
        Ok(())
    }

    #[test]
    fn formatter_runs_with_an_active_host_admission() -> Test {
        let scratch = Scratch::new("permit")?;
        let root = scratch.dir();
        let tool = root.join("formatter");
        let document = root.join("lib.rs");
        std::fs::write(&document, "pub fn saved() {}\n")?;
        std::fs::write(
            &tool,
            r#"#!/bin/sh
for fd in /proc/$PPID/fd/*; do
    case "$(readlink "$fd")" in
        */crabinary-permits-*/hold-*) cat; exit 0 ;;
    esac
done
exit 11
"#,
        )?;
        std::fs::set_permissions(&tool, std::fs::Permissions::from_mode(0o755))?;
        let reply = operation(&format_frame(root, &document, &tool)?, &full(root))?;
        assert!(matches!(
            reply,
            ExternalWorkerResponse::Formatted { exit_code: 0, .. }
        ));
        Ok(())
    }

    #[test]
    fn mixed_applicability_or_foreign_spans_reject_the_whole_quick_fix() -> Test {
        let file = "/probe/src/child.rs";
        for (destination, confidence, count) in [
            (file, "MachineApplicable", 1),
            ("/probe/src/lib.rs", "MachineApplicable", 0),
            (file, "MaybeIncorrect", 0),
        ] {
            let message = sonic_rs::json!({
                "level":"error","message":"mismatch",
                "spans":[{"file_name":file,"byte_start":1,"byte_end":2,"is_primary":true}],
                "children":[{"level":"help","message":"wrap","children":[],"spans":[
                    {"file_name":file,"byte_start":0,"byte_end":0,"is_primary":true,
                     "suggested_replacement":"(","suggestion_applicability":"MachineApplicable"},
                    {"file_name":destination,"byte_start":3,"byte_end":3,"is_primary":true,
                     "suggested_replacement":")","suggestion_applicability":confidence}
                ]}]
            });
            let fixes = action_edits(&sonic_rs::to_string(&message)?, file, "abc", 0..3)?;
            assert_eq!(fixes.len(), count);
            if let Some((_, edits)) = fixes.first() {
                assert_eq!(edits.len(), 2);
            }
        }
        Ok(())
    }

    #[test]
    fn compiler_actions_offer_only_machine_applicable_edits_in_the_requested_range() -> Test {
        let scratch = Scratch::new("actions")?;
        let file = scratch.dir().join("lib.rs");
        let text = "pub fn f() { let mut n = 7; assert_eq!(n, 7); }\n";
        std::fs::write(&file, "pub fn f() {}\n")?;
        let (inputs, output) = suggestions(scratch.dir(), &file, text, &full(scratch.dir()))?;
        assert!(inputs.current());
        let stderr = String::from_utf8(output)?;
        let file = file.to_str().ok_or("invalid test path")?;
        let actions = action_edits(&stderr, file, text, 17..20)?;
        let [(_, edits)] = actions.as_slice() else {
            return Err("expected one unused_mut fix".into());
        };
        let [edit] = edits.as_slice() else {
            return Err("expected one deletion".into());
        };
        assert_eq!(
            (edit.byte_start, edit.byte_end, edit.new_text.as_str()),
            (17, 21, "")
        );
        assert_eq!(action_edits(&stderr, file, text, 0..3)?, []);
        Ok(())
    }

    #[test]
    fn denied_external_requests_never_execute_tools_or_build_scripts() -> Test {
        let scratch = Scratch::new("deny")?;
        let root = scratch.dir();
        let document = root.join("lib.rs");
        std::fs::write(&document, "fn main() {}\n")?;
        let sentinel = root.join("ran");
        let tool = root.join("fake-tool.sh");
        script(&tool, &sentinel)?;
        let frame = format_frame(root, &document, &tool)?;
        assert!(matches!(
            operation(&frame, &WorkspaceTrust::Untrusted),
            Err(CrabinaryError::TrustDenied { .. })
        ));
        let no_tools = WorkspaceTrust::Trusted(TrustGrant::with_capabilities(
            root.to_owned(),
            TrustGrant::BUILD_SCRIPTS,
        ));
        assert!(matches!(
            operation(&frame, &no_tools),
            Err(CrabinaryError::TrustDenied { .. })
        ));
        let outside = root.parent().ok_or("missing parent")?.join("outside.rs");
        assert!(matches!(
            operation(&format_frame(root, &outside, &tool)?, &full(root)),
            Err(CrabinaryError::Protocol { code: -32_602, .. })
        ));
        assert!(!sentinel.exists());
        let build = build_script_frame(root, &tool, &root.join("out"))?;
        assert!(matches!(
            operation(&build, &WorkspaceTrust::Untrusted),
            Err(CrabinaryError::TrustDenied { .. })
        ));
        let external_only = WorkspaceTrust::Trusted(TrustGrant::with_capabilities(
            root.to_owned(),
            TrustGrant::EXTERNAL_TOOLS,
        ));
        assert!(matches!(
            operation(&build, &external_only),
            Err(CrabinaryError::TrustDenied { .. })
        ));
        assert!(!sentinel.exists());
        let ran = operation(&build, &full(root))?;
        assert!(matches!(
            ran,
            ExternalWorkerResponse::BuildScriptRan { exit_code: 0, .. }
        ));
        assert!(sentinel.exists());
        Ok(())
    }

    #[test]
    fn untrusted_and_outside_workspace_checks_are_refused() -> Test {
        let scratch = Scratch::new("check")?;
        let root = scratch.dir();
        let document = root.join("lib.rs");
        std::fs::write(&document, "pub fn value() -> i32 { 1 }\n")?;
        let frame = check_frame(&document)?;
        assert!(matches!(
            operation(&frame, &WorkspaceTrust::Untrusted),
            Err(CrabinaryError::TrustDenied { .. })
        ));
        let outside = root.parent().ok_or("missing parent")?.join("outside.rs");
        assert!(matches!(
            operation(&check_frame(&outside)?, &full(root)),
            Err(CrabinaryError::Protocol { code: -32_602, .. })
        ));
        Ok(())
    }

    #[test]
    fn formatting_through_symlinked_workspace_root_is_contained() -> Test {
        let scratch = Scratch::new("link-format")?;
        let real = scratch.dir().join("real");
        std::fs::create_dir_all(real.join("src"))?;
        let real = real.canonicalize()?;
        let link = scratch.dir().join("link");
        std::os::unix::fs::symlink(&real, &link)?;
        let sentinel = scratch.dir().join("ran");
        let tool = scratch.dir().join("fake-tool.sh");
        script(&tool, &sentinel)?;
        let frame = format_frame(&real, &link.join("src/lib.rs"), &tool)?;
        let reply = operation(&frame, &full(&real))?;
        assert!(matches!(
            reply,
            ExternalWorkerResponse::Formatted { exit_code: 0, .. }
        ));
        assert!(sentinel.exists());
        Ok(())
    }
}
