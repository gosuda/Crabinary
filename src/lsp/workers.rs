use std::cell::{Cell, OnceCell};
use std::collections::{BTreeMap, HashMap};
use std::env;
use std::io::{BufReader, BufWriter};
use std::os::unix::fs::MetadataExt;
use std::os::unix::process::CommandExt;
use std::path::{Path, PathBuf};
use std::process::{Child, ChildStdin, ChildStdout, Command, Stdio};
use std::sync::mpsc::{SyncSender, sync_channel};
use std::sync::{Arc, Mutex};
use std::time::Instant;

use sonic_rs::{Value, json};

use super::WorkerRole;
use super::external::{ACTIONS, CHECK, TRUSTED_ROOT, action_edits, saved_diagnostics};
use super::lifecycle::Id;
use super::protocol::{error, invalid, range, resolve_document};
use super::responses::{Answer, CompilerInputs, diagnostics, inspection};
use super::session::{Event, Settings};
use crate::adapter::{
    AdapterRequest, AdapterResponse, ExternalWorkerRequest, ExternalWorkerResponse, HoverPayload,
    InspectOverlayRequest, LocationsPayload, OverlayQuery, SnapshotHash, WorkspaceTrust,
    locate_adapter_bin,
};
use crate::codegen_policy::OverlayInspection;
use crate::error::CrabinaryError;
use crate::execution::{AnalysisPurpose, CliCommand, CliRequest, workspace_root_for};
use crate::plan::{TomlArena, TomlDoc, TomlLimits};
use crate::syntax::{Document, Snapshot};
use crate::wire::{
    DEFAULT_MAX_FRAME_BYTES, StrListView, WireReader, WireWriter, read_frame, write_frame,
};

#[derive(Debug)]
pub(super) enum Operation {
    Symbols,
    Folding,
    Selection(Vec<u32>),
    Tokens,
    Hints(u32, u32),
    WorkspaceSymbols(String),
    CodeActions(u32, u32),
    Diagnostic,
    Definition(u32),
    Hover(u32),
    Completion(u32),
    References {
        offset: u32,
        include_declaration: bool,
    },
    Prepare(u32),
    Rename(u32, String),
    Signature(u32),
    Format,
    Check,
}

pub(super) const ACTION_CONTROLS: &[&str] = &["--crabinary-inputs", "--crabinary-actions"];

impl Operation {
    pub const fn role(&self) -> WorkerRole {
        match self {
            Self::Symbols | Self::Folding | Self::Selection(_) => WorkerRole::Syntax,
            Self::Format | Self::Check | Self::CodeActions(..) => WorkerRole::External,
            _ => WorkerRole::Semantic,
        }
    }

    pub const fn shutdown(&self) -> Shutdown {
        match self {
            Self::Check => Shutdown::WorkerOnly,
            _ => Shutdown::ProcessGroup,
        }
    }

    fn evidence(&self) -> &'static [&'static str] {
        match self {
            Self::Diagnostic | Self::References { .. } | Self::Prepare(_) | Self::Rename(..) => {
                &["--crabinary-inputs"]
            }
            _ => &[],
        }
    }

    fn query(&self) -> Result<OverlayQuery<'_>, CrabinaryError> {
        Ok(match self {
            Self::Symbols => OverlayQuery::DocumentSymbols,
            Self::Folding => OverlayQuery::FoldingRanges,
            Self::Selection(offsets) => OverlayQuery::SelectionRanges {
                byte_offsets: crate::adapter::U32SliceView::from_slice(offsets),
            },
            Self::Tokens => OverlayQuery::SemanticTokens,
            Self::Hints(..) => OverlayQuery::InlayHints,
            Self::WorkspaceSymbols(query) => OverlayQuery::WorkspaceSymbols { query },
            Self::Diagnostic => OverlayQuery::SemanticDiagnostics,
            Self::Definition(offset) => OverlayQuery::Definition {
                byte_offset: *offset,
            },
            Self::Hover(offset) => OverlayQuery::Hover {
                byte_offset: *offset,
            },
            Self::Completion(offset) => OverlayQuery::Completion {
                byte_offset: *offset,
            },
            Self::References { offset, .. } | Self::Prepare(offset) => OverlayQuery::References {
                byte_offset: *offset,
            },
            Self::Rename(offset, new_name) => OverlayQuery::Rename {
                byte_offset: *offset,
                new_name,
            },
            Self::Signature(offset) => OverlayQuery::SignatureHelp {
                byte_offset: *offset,
            },
            Self::Check | Self::Format | Self::CodeActions(..) => return Err(invalid()),
        })
    }
}

pub(super) struct Job {
    pub id: Id,
    pub seq: u64,
    pub path: String,
    pub op: Operation,
    pub settings: Arc<Settings>,
    pub snapshot: Snapshot,
    pub revision: u64,
    pub submitted: Instant,
}

impl Job {
    fn analysis_purpose(&self) -> Result<AnalysisPurpose, CrabinaryError> {
        let purpose = match self.op {
            Operation::References { .. } => AnalysisPurpose::References,
            Operation::Prepare(_) | Operation::Rename(..) => AnalysisPurpose::Rename,
            _ => return Ok(AnalysisPurpose::Target),
        };
        if super::responses::unwritten_discovered_target(
            Path::new(&self.settings.root),
            Path::new(&self.path),
            &self.snapshot,
        ) {
            return Err(error(
                -32_803,
                "unsaved discovered target must be saved first",
            ));
        }
        Ok(purpose)
    }

    pub fn document(&self) -> Result<&Document, CrabinaryError> {
        self.snapshot.get(&self.path).ok_or_else(invalid)
    }

    fn dependency_validator<'a>(
        &'a self,
        inputs: &'a mut CompilerInputs,
    ) -> impl FnMut(&Path, Option<SnapshotHash>) -> bool + 'a {
        let overlays = OnceCell::new();
        move |path, hash| {
            let Some(files) = overlays.get_or_init(|| self.source_hashes()) else {
                return false;
            };
            let Some(resolved) = resolve_document(path) else {
                if hash.is_none() {
                    inputs.record(path, None);
                }
                return hash.is_none();
            };
            if let Some(open) = files.get(&resolved) {
                return Some(*open) == hash;
            }
            inputs.record(path, hash);
            true
        }
    }

    fn source_hashes(&self) -> Option<HashMap<PathBuf, SnapshotHash>> {
        let mut hashes = HashMap::with_capacity(self.snapshot.len());
        for (file, doc) in self.snapshot.iter() {
            let path = resolve_document(Path::new(file))?;
            if hashes.insert(path, doc.overlay.overlay_hash()).is_some() {
                return None;
            }
        }
        Some(hashes)
    }

    pub fn failure_key(&self) -> blake3::Hash {
        let mut key = blake3::Hasher::new();
        self.hash_kind(&mut key);
        key.update(self.path.as_bytes()).update(&[0]);
        let tool = match self.op {
            Operation::Format => env::var_os("PATH").and_then(|path| {
                env::split_paths(&path)
                    .map(|dir| dir.join("rustfmt"))
                    .find(|file| file.is_file())
            }),
            Operation::Check => env::current_exe().ok(),
            _ => adapter().ok(),
        };
        if let Some(tool) = tool
            && let Ok(meta) = tool.metadata()
        {
            for field in [meta.dev(), meta.ino(), meta.len()] {
                key.update(&field.to_le_bytes());
            }
            key.update(&meta.mtime().to_le_bytes())
                .update(&meta.mtime_nsec().to_le_bytes());
        }
        for (path, doc) in self.snapshot.iter() {
            if self.op.role() == WorkerRole::Semantic
                || matches!(self.op, Operation::CodeActions(..))
                || path == &self.path
            {
                key.update(path.as_bytes())
                    .update(doc.overlay.overlay_hash().as_bytes());
            }
        }
        if self.op.role() == WorkerRole::Semantic
            || matches!(self.op, Operation::Check | Operation::CodeActions(..))
        {
            let root = Path::new(&self.settings.root);
            hash_directory(&mut key, root, root);
        } else if matches!(self.op, Operation::Format) {
            self.hash_format_inputs(&mut key);
        }
        key.finalize()
    }
}

impl Job {
    fn manifest_dirs(&self) -> impl Iterator<Item = &Path> {
        Path::new(&self.path)
            .ancestors()
            .skip(1)
            .take_while(move |dir| dir.starts_with(&self.settings.root))
    }

    fn hash_format_inputs(&self, key: &mut blake3::Hasher) {
        let root = Path::new(&self.settings.root);
        let record = |key: &mut blake3::Hasher, file: PathBuf| {
            if let Ok(meta) = file.metadata() {
                hash_file(key, root, &file, &meta);
            }
        };
        for dir in self.manifest_dirs() {
            record(key, dir.join("Cargo.toml"));
        }
        let home = env::var_os("HOME").map(PathBuf::from);
        let config = env::var_os("XDG_CONFIG_HOME")
            .filter(|dir| !dir.is_empty())
            .map(PathBuf::from)
            .or_else(|| home.as_ref().map(|dir| dir.join(".config")))
            .map(|dir| dir.join("rustfmt"));
        for dir in root
            .ancestors()
            .chain(home.as_deref())
            .chain(config.as_deref())
        {
            for name in [".rustfmt.toml", "rustfmt.toml"] {
                record(key, dir.join(name));
            }
        }
    }

    fn formatter_edition(&self) -> Result<String, CrabinaryError> {
        let root = Path::new(&self.settings.root);
        for dir in self.manifest_dirs() {
            let manifest = dir.join("Cargo.toml");
            if !manifest.try_exists().map_err(|_| invalid())? {
                continue;
            }
            let source = std::fs::read_to_string(manifest).map_err(|_| invalid())?;
            let mut arena = TomlArena::new();
            let doc = TomlDoc::parse_into(&source, TomlLimits::CARGO, &mut arena)?;
            let mut scratch = String::new();
            let package = doc.root().get("package").ok_or_else(invalid)?;
            let inherited = package
                .get("edition")
                .and_then(|edition| edition.get("workspace"))
                .and_then(crate::plan::TomlNode::as_bool);
            if inherited != Some(true) {
                return Ok(doc
                    .get_str(&["package", "edition"], &mut scratch)?
                    .unwrap_or("2015")
                    .to_owned());
            }
            let workspace = workspace_root_for(&CliRequest {
                command: CliCommand::Check,
                workspace_root: dir.to_owned(),
                args: Vec::new(),
                trust: self.settings.trust.clone(),
            })?;
            if !workspace.starts_with(root) {
                return Err(invalid());
            }
            let source =
                std::fs::read_to_string(workspace.join("Cargo.toml")).map_err(|_| invalid())?;
            let doc = TomlDoc::parse_into(&source, TomlLimits::CARGO, &mut arena)?;
            return doc
                .get_str(&["workspace", "package", "edition"], &mut scratch)?
                .map(str::to_owned)
                .ok_or_else(invalid);
        }
        Ok("2024".into())
    }

    fn hash_kind(&self, key: &mut blake3::Hasher) {
        let name = match &self.op {
            Operation::Symbols => "symbols",
            Operation::Folding => "folding",
            Operation::Selection(_) => "selection",
            Operation::Tokens => "tokens",
            Operation::Hints(..) => "hints",
            Operation::WorkspaceSymbols(_) => "workspace symbols",
            Operation::CodeActions(..) => "code actions",
            Operation::Diagnostic => "diagnostic",
            Operation::Definition(_) => "definition",
            Operation::Hover(_) => "hover",
            Operation::Completion(_) => "completion",
            Operation::References {
                include_declaration,
                ..
            } => {
                key.update(&[u8::from(*include_declaration)]);
                "references"
            }
            Operation::Prepare(_) => "prepare",
            Operation::Rename(..) => "rename",
            Operation::Signature(_) => "signature",
            Operation::Format => "format",
            Operation::Check => "check",
        };
        key.update(name.as_bytes()).update(&[0]);
    }
}

fn hash_directory(key: &mut blake3::Hasher, root: &Path, directory: &Path) {
    let Ok(entries) = std::fs::read_dir(directory) else {
        return;
    };
    let mut entries = entries.flatten().collect::<Vec<_>>();
    entries.sort_by_key(std::fs::DirEntry::file_name);
    for entry in entries {
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let name = entry.file_name();
        if directory == root && is_root_skipped(&name) {
            continue;
        }
        let path = entry.path();
        if meta.is_dir() {
            hash_directory(key, root, &path);
        } else if meta.is_file() || meta.is_symlink() {
            hash_file(key, root, &path, &meta);
        }
    }
}

fn is_root_skipped(name: &std::ffi::OsStr) -> bool {
    name.to_str().is_some_and(|s| {
        s == "target" || s == ".git" || s == ".outline" || s.starts_with(".crabinary")
    })
}

fn hash_file(key: &mut blake3::Hasher, root: &Path, path: &Path, meta: &std::fs::Metadata) {
    let relative = path.strip_prefix(root).unwrap_or(path);
    key.update(relative.as_os_str().as_encoded_bytes())
        .update(&[0])
        .update(&meta.dev().to_le_bytes())
        .update(&meta.ino().to_le_bytes())
        .update(&meta.ctime().to_le_bytes())
        .update(&meta.ctime_nsec().to_le_bytes())
        .update(&meta.len().to_le_bytes())
        .update(&meta.mtime().to_le_bytes())
        .update(&meta.mtime_nsec().to_le_bytes());
}

pub(super) fn authorize(trust: &WorkspaceTrust, root: &Path) -> Result<(), CrabinaryError> {
    if trust
        .grant()
        .is_some_and(|grant| grant.workspace_root == root && grant.allows_external_tools())
    {
        Ok(())
    } else {
        Err(CrabinaryError::TrustDenied {
            workspace: root.to_owned(),
            operation: "external editor tool",
        })
    }
}

fn adapter() -> Result<PathBuf, CrabinaryError> {
    let resolved = locate_adapter_bin();
    if resolved.is_ok() || env::var_os("CRABINARY_ADAPTER_BIN").is_some() {
        return resolved;
    }
    if let Some(target) = env::var_os("CARGO_TARGET_DIR") {
        for profile in ["debug", "release", ""] {
            let candidate = Path::new(&target)
                .join(profile)
                .join("crabinary-rustc-1-100");
            if candidate.is_file() {
                return Ok(candidate);
            }
        }
    }
    resolved
}

pub(super) fn command(role: WorkerRole) -> Result<Command, CrabinaryError> {
    let (program, name) = match role {
        WorkerRole::Syntax => (adapter()?, "syntax"),
        WorkerRole::Semantic => (adapter()?, "semantic"),
        WorkerRole::External => (
            env::current_exe().map_err(|e| CrabinaryError::io("locate external worker", e))?,
            "external",
        ),
    };
    let mut command = Command::new(program);
    command.args(["--worker", name]);
    Ok(command)
}

type Environment = BTreeMap<String, String>;
type ActiveChild = Arc<Mutex<Option<Child>>>;

fn start(command: &mut Command) -> Result<(Child, ChildStdin, ChildStdout), CrabinaryError> {
    let mut child = command
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .process_group(0)
        .spawn()
        .map_err(|e| CrabinaryError::io("start editor worker", e))?;
    let stdin = child.stdin.take().ok_or_else(disconnected)?;
    let stdout = child.stdout.take().ok_or_else(disconnected)?;
    Ok((child, stdin, stdout))
}

pub(super) struct Process {
    child: ActiveChild,
    jobs: SyncSender<Arc<Job>>,
    shutdown: Cell<Shutdown>,
}

impl Process {
    pub fn spawn(
        role: WorkerRole,
        generation: u64,
        settings: &Settings,
        events: SyncSender<Event>,
    ) -> Result<Self, CrabinaryError> {
        let mut command = command(role)?;
        if role == WorkerRole::External {
            authorize(&settings.trust, Path::new(&settings.root))?;
            command.env(TRUSTED_ROOT, &settings.root);
        }
        let (child, stdin, stdout) = start(&mut command)?;
        let child = Arc::new(Mutex::new(Some(child)));
        let mut wire = Transport {
            child: Arc::clone(&child),
            environment: Environment::new(),
            compiler_inputs: CompilerInputs::default(),
            stdin: BufWriter::new(stdin),
            stdout: BufReader::new(stdout),
            rx: Vec::new(),
            tx: Vec::new(),
            previous: Snapshot::default(),
        };
        let (jobs, receiver) = sync_channel::<Arc<Job>>(1);
        std::thread::spawn(move || {
            for job in receiver {
                let result = wire.perform(&job);
                if events
                    .send(Event::Finished {
                        role,
                        generation,
                        seq: job.seq,
                        result,
                    })
                    .is_err()
                {
                    break;
                }
            }
        });
        Ok(Self {
            child,
            jobs,
            shutdown: Cell::new(Shutdown::ProcessGroup),
        })
    }

    pub fn submit(&self, job: &Arc<Job>) -> Result<(), CrabinaryError> {
        self.jobs
            .try_send(Arc::clone(job))
            .map_err(|_| disconnected())?;
        self.shutdown.set(job.op.shutdown());
        Ok(())
    }
}

#[derive(Clone, Copy)]
pub(super) enum Shutdown {
    WorkerOnly,
    ProcessGroup,
}

impl Shutdown {
    pub fn terminate(self, child: &mut Child) {
        if matches!(self, Self::ProcessGroup)
            && let Ok(raw) = i32::try_from(child.id())
            && let Some(pid) = rustix::process::Pid::from_raw(raw)
        {
            let _ = rustix::process::kill_process_group(pid, rustix::process::Signal::KILL);
        }
        let _ = child.kill();
        let _ = child.wait();
    }
}

impl Drop for Process {
    fn drop(&mut self) {
        let mut active = self
            .child
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner);
        if let Some(mut child) = active.take() {
            self.shutdown.get().terminate(&mut child);
        }
    }
}

fn disconnected() -> CrabinaryError {
    CrabinaryError::AdapterProtocol {
        detail: "editor worker disconnected".into(),
    }
}

fn references_answer(answer: Answer, mut reads: CompilerInputs) -> Result<Answer, CrabinaryError> {
    match answer {
        Answer::Json(value) => Ok(Answer::References(value, reads)),
        Answer::References(value, inner) => {
            reads.extend(inner);
            Ok(Answer::References(value, reads))
        }
        _ => Err(invalid()),
    }
}

pub(super) fn rustc_arguments<'a>(
    args: &[String],
    environment: &Environment,
    controls: &[&str],
    bytes: &'a mut Vec<u8>,
) -> Result<StrListView<'a>, CrabinaryError> {
    let mut writer = WireWriter::clear(bytes);
    for arg in args {
        writer.write_str(arg)?;
    }
    for (key, value) in environment {
        let hash = blake3::hash(value.as_bytes());
        writer.write_str(&format!("--crabinary-env={key}={hash}"))?;
    }
    for control in controls {
        writer.write_str(control)?;
    }
    let len = args.len() + environment.len() + controls.len();
    StrListView::from_raw(u32::try_from(len).map_err(|_| invalid())?, bytes)
}

#[derive(Clone, Copy)]
struct ReferenceTargets<'a> {
    args: StrListView<'a>,
    variants: &'a [Vec<String>],
    consumers: &'a [(Vec<String>, Environment)],
}

struct Transport {
    child: ActiveChild,
    environment: Environment,
    compiler_inputs: CompilerInputs,
    stdin: BufWriter<ChildStdin>,
    stdout: BufReader<ChildStdout>,
    tx: Vec<u8>,
    rx: Vec<u8>,
    previous: Snapshot,
}

impl Transport {
    fn configure(&mut self, environment: &Environment) -> Result<(), CrabinaryError> {
        if self.environment == *environment {
            return Ok(());
        }
        let mut active = self.child.lock().map_err(|_| disconnected())?;
        let prior = active.as_mut().ok_or_else(disconnected)?;
        let (child, stdin, stdout) = start(command(WorkerRole::Semantic)?.envs(environment))?;
        Shutdown::ProcessGroup.terminate(prior);
        *prior = child;
        self.stdin = BufWriter::new(stdin);
        self.stdout = BufReader::new(stdout);
        self.previous = Snapshot::default();
        self.environment.clone_from(environment);
        Ok(())
    }

    fn exchange(&mut self) -> Result<WireReader<'_>, CrabinaryError> {
        write_frame(&mut self.stdin, &self.tx)?;
        let frame = read_frame(&mut self.stdout, &mut self.rx, DEFAULT_MAX_FRAME_BYTES)?
            .ok_or_else(disconnected)?;
        Ok(WireReader::new(frame))
    }

    fn request(&mut self, req: &AdapterRequest<'_>) -> Result<AdapterResponse, CrabinaryError> {
        req.encode(&mut WireWriter::clear(&mut self.tx))?;
        let mut reader = self.exchange()?;
        let response = AdapterResponse::decode(&mut reader)?;
        reader.finish()?;
        if matches!(response, AdapterResponse::Error { .. }) {
            return Err(error(
                -32_803,
                "incomplete analysis; retry after refreshing inputs",
            ));
        }
        Ok(response)
    }

    fn synchronize(&mut self, job: &Job) -> Result<(), CrabinaryError> {
        let previous = Arc::clone(&self.previous);
        if Arc::ptr_eq(&previous, &job.snapshot) {
            return Ok(());
        }
        for path in previous
            .keys()
            .filter(|path| !job.snapshot.contains_key(*path))
        {
            let reply = self.request(&AdapterRequest::CloseOverlay {
                session_id: 1,
                document_path: path,
            })?;
            if !matches!(
                reply,
                AdapterResponse::OverlaySynced {
                    session_id: 1,
                    document_generation: 0
                }
            ) {
                return Err(disconnected());
            }
        }
        if job.op.role() == WorkerRole::Syntax {
            return Ok(());
        }
        for (path, doc) in job.snapshot.iter() {
            if *path == job.path
                || previous
                    .get(path)
                    .is_some_and(|old| Arc::ptr_eq(&old.overlay, &doc.overlay))
            {
                continue;
            }
            self.sync_document(path, doc)?;
        }
        Ok(())
    }

    fn sync_document(&mut self, path: &str, doc: &Document) -> Result<(), CrabinaryError> {
        let overlay = &doc.overlay;
        let reply = self.request(&AdapterRequest::SyncOverlay {
            session_id: overlay.session_id(),
            document_generation: overlay.document_generation(),
            base: overlay.base(),
            overlay_hash: overlay.overlay_hash(),
            document_path: path,
            document_version: overlay.version(),
            document_text: overlay.text(),
        })?;
        match reply {
            AdapterResponse::OverlaySynced {
                session_id: 1,
                document_generation,
            } if document_generation == overlay.document_generation() => Ok(()),
            _ => Err(disconnected()),
        }
    }

    fn inspect(
        &mut self,
        job: &Job,
        query: OverlayQuery<'_>,
        rustc_args: StrListView<'_>,
    ) -> Result<OverlayInspection, CrabinaryError> {
        let overlay = &job.document()?.overlay;
        let request = InspectOverlayRequest {
            session_id: overlay.session_id(),
            request_id: job.seq,
            document_generation: overlay.document_generation(),
            base: overlay.base(),
            overlay_hash: overlay.overlay_hash(),
            document_path: &job.path,
            document_version: overlay.version(),
            document_text: overlay.text(),
            workspace_root: &job.settings.root,
            trusted: job.settings.trust.is_trusted(),
            rustc_args,
            query,
        };
        let _permit = crate::execution::acquire_work_permit()?;
        match self.request(&AdapterRequest::InspectOverlay(request))? {
            AdapterResponse::OverlayResult {
                request_id,
                document_generation,
                complete,
                diagnostics,
                mut payload,
            } if request_id == job.seq && document_generation == overlay.document_generation() => {
                if !job.op.evidence().is_empty() {
                    let inputs = CompilerInputs::for_inspection(&job.op, complete, &mut payload)?;
                    self.compiler_inputs.extend(inputs);
                }
                Ok(OverlayInspection {
                    request_id,
                    document_generation,
                    complete,
                    diagnostics,
                    payload,
                })
            }
            _ => Err(disconnected()),
        }
    }

    fn inspect_snapshot(
        &mut self,
        job: &Job,
        rustc_args: StrListView<'_>,
    ) -> Result<OverlayInspection, CrabinaryError> {
        self.synchronize(job).map_err(|_| disconnected())?;
        let reply = self.inspect(job, job.op.query()?, rustc_args);
        if matches!(reply, Err(CrabinaryError::Protocol { .. })) {
            self.sync_document(&job.path, job.document()?)
                .map_err(|_| disconnected())?;
        }
        self.previous = Arc::clone(&job.snapshot);
        reply
    }

    fn perform(&mut self, job: &Job) -> Result<Answer, CrabinaryError> {
        let role = job.op.role();
        if role == WorkerRole::External {
            return self.external(job);
        }
        if role == WorkerRole::Semantic
            && !Arc::ptr_eq(&self.previous, &job.snapshot)
            && job.snapshot.values().any(|doc| !doc.synced)
        {
            return Err(error(-32_803, "open documents need resynchronization"));
        }
        let purpose = job.analysis_purpose()?;
        let pinned = (purpose == AnalysisPurpose::References)
            .then(|| {
                super::responses::Destinations::capture(
                    Path::new(&job.settings.root),
                    &job.snapshot,
                    &job.op,
                )
            })
            .transpose()?;
        let inputs = (role == WorkerRole::Semantic)
            .then(|| {
                crate::execution::editor_inputs(
                    Path::new(&job.settings.root),
                    Path::new(&job.path),
                    &job.settings.trust,
                    purpose,
                )
                .map_err(|_| error(-32_803, "target configuration is incomplete"))
            })
            .transpose()?;
        let mut bytes = Vec::new();
        self.compiler_inputs = CompilerInputs::default();
        let (rustc_args, variants, consumers) = if let Some((args, scope)) = &inputs {
            if !scope.metadata_matches(job.dependency_validator(&mut self.compiler_inputs)) {
                return Err(error(-32_803, "dependency metadata requires saved sources"));
            }
            self.configure(&scope.environment)?;
            (
                rustc_arguments(args, &scope.environment, job.op.evidence(), &mut bytes)?,
                scope.variants.as_slice(),
                scope.consumers.as_slice(),
            )
        } else {
            (StrListView::EMPTY, &[][..], &[][..])
        };
        let diagnostic_inputs = super::responses::DiagnosticInputs::capture(job, rustc_args)?;
        let reply = self.inspect_snapshot(job, rustc_args)?;
        let validation = if !reply.complete && purpose != AnalysisPurpose::Target {
            Err(error(-32_803, "analysis is incomplete"))
        } else if purpose == AnalysisPurpose::Rename {
            self.verify_edit_variants(job, &reply.payload, variants)
        } else {
            Ok(())
        };
        if let Err(err) = validation {
            if matches!(job.op, Operation::Rename(..))
                && matches!(err, CrabinaryError::Protocol { .. })
            {
                return Ok(Answer::Rename(
                    Err(err),
                    std::mem::take(&mut self.compiler_inputs),
                ));
            }
            return Err(err);
        }
        if purpose == AnalysisPurpose::References
            && pinned.as_ref().is_some_and(|files| !files.current(job))
        {
            return Err(super::responses::stale());
        }
        if purpose == AnalysisPurpose::References && (!variants.is_empty() || !consumers.is_empty())
        {
            let files = pinned.ok_or_else(invalid)?;
            if !consumers.is_empty() && !files.saved(&job.snapshot) {
                return Err(error(-32_803, "consumer metadata requires saved sources"));
            }
            let targets = ReferenceTargets {
                args: rustc_args,
                variants,
                consumers,
            };
            let value = self.references(job, &reply.payload, targets)?;
            if !files.current(job) || !self.compiler_inputs.current() {
                return Err(super::responses::stale());
            }
            return Ok(Answer::References(
                value,
                std::mem::take(&mut self.compiler_inputs),
            ));
        }
        if let Operation::Selection(offsets) = &job.op
            && !reply.payload.is_empty()
        {
            return self.selections(job, offsets, reply);
        }
        self.finish_inspection(job, reply, diagnostic_inputs, rustc_args)
    }

    fn finish_inspection(
        &mut self,
        job: &Job,
        reply: OverlayInspection,
        diagnostic_inputs: super::responses::DiagnosticInputs,
        rustc_args: StrListView<'_>,
    ) -> Result<Answer, CrabinaryError> {
        match job.op {
            Operation::Hover(offset) if !reply.payload.is_empty() => {
                self.hover(job, offset, &reply, rustc_args)
            }
            Operation::References {
                offset,
                include_declaration: false,
            } => {
                let declaration = self
                    .definition(job, offset, rustc_args)?
                    .ok_or_else(invalid)?;
                if !self.compiler_inputs.current() {
                    return Err(super::responses::stale());
                }
                let answer = inspection(job, reply, Some(declaration))?;
                references_answer(answer, std::mem::take(&mut self.compiler_inputs))
            }
            Operation::References { .. } if !self.compiler_inputs.current() => {
                Err(super::responses::stale())
            }
            Operation::References { .. } => {
                let answer =
                    diagnostic_inputs.finish(job, reply, rustc_args, CompilerInputs::default())?;
                references_answer(answer, std::mem::take(&mut self.compiler_inputs))
            }
            _ => diagnostic_inputs.finish(
                job,
                reply,
                rustc_args,
                std::mem::take(&mut self.compiler_inputs),
            ),
        }
    }

    fn verify_edit_variants(
        &mut self,
        job: &Job,
        payload: &[u8],
        variants: &[Vec<String>],
    ) -> Result<(), CrabinaryError> {
        let mut bytes = Vec::new();
        for variant in variants {
            let args = rustc_arguments(variant, &self.environment, job.op.evidence(), &mut bytes)?;
            let result = self.inspect(job, job.op.query()?, args)?;
            if !result.complete || result.payload != payload {
                return Err(error(-32_803, "edit differs across target configurations"));
            }
        }
        Ok(())
    }

    fn references(
        &mut self,
        job: &Job,
        payload: &[u8],
        targets: ReferenceTargets<'_>,
    ) -> Result<Value, CrabinaryError> {
        let Operation::References {
            offset,
            include_declaration,
        } = job.op
        else {
            return Err(invalid());
        };
        let incomplete = || error(-32_803, "consumer analysis is incomplete");
        let declaration = self
            .definition(job, offset, targets.args)?
            .ok_or_else(incomplete)?;
        let mut spans = LocationsPayload::from_payload_bytes(payload)?.0;
        if !spans.contains(&declaration) {
            return Err(incomplete());
        }
        let mut bytes = Vec::new();
        for variant in targets.variants {
            let args = rustc_arguments(variant, &self.environment, job.op.evidence(), &mut bytes)?;
            let result = self.inspect(job, job.op.query()?, args)?;
            if !result.complete
                || self.definition(job, offset, args)?.as_ref() != Some(&declaration)
            {
                return Err(incomplete());
            }
            let uses = LocationsPayload::from_payload_bytes(&result.payload)?.0;
            if !uses.contains(&declaration) {
                return Err(incomplete());
            }
            spans.extend(uses);
        }
        if !targets.consumers.is_empty() && declaration.file != job.path {
            return Err(incomplete());
        }
        let query = OverlayQuery::References {
            byte_offset: declaration.byte_start,
        };
        for (consumer, environment) in targets.consumers {
            self.configure(environment)?;
            self.synchronize(job).map_err(|_| disconnected())?;
            let args = rustc_arguments(consumer, environment, job.op.evidence(), &mut bytes)?;
            let result = self.inspect(job, query, args)?;
            self.previous = Arc::clone(&job.snapshot);
            if !result.complete {
                return Err(incomplete());
            }
            let uses = LocationsPayload::from_payload_bytes(&result.payload)?.0;
            if uses.is_empty() || uses.iter().any(|span| span.file == job.path) {
                return Err(incomplete());
            }
            spans.extend(uses);
        }
        if !include_declaration {
            spans.retain(|span| *span != declaration);
        }
        spans.sort_unstable_by(|a, b| {
            (&a.file, a.byte_start, a.byte_end).cmp(&(&b.file, b.byte_start, b.byte_end))
        });
        spans.dedup();
        super::responses::locations(job, &spans)
    }

    fn hover(
        &mut self,
        job: &Job,
        offset: u32,
        reply: &OverlayInspection,
        rustc_args: StrListView<'_>,
    ) -> Result<Answer, CrabinaryError> {
        let mut hover = HoverPayload::from_payload_bytes(&reply.payload)?;
        if let Some(span) = &hover.span
            && let Some(declaration) = self.definition(job, offset, rustc_args)?
            && declaration.file == job.path
            && *span != declaration
        {
            let at_definition = self.inspect(
                job,
                OverlayQuery::Hover {
                    byte_offset: declaration.byte_start,
                },
                rustc_args,
            )?;
            let signature = HoverPayload::from_payload_bytes(&at_definition.payload)?;
            if let (Some(label), Some(ty)) = (&signature.contents, &hover.contents)
                && signature.span.as_ref() == Some(&declaration)
                && label
                    .strip_suffix(ty)
                    .is_some_and(|prefix| prefix.ends_with(": "))
            {
                hover.contents = signature.contents;
            }
        }
        super::responses::hover(job.document()?, hover)
    }

    fn selections(
        &mut self,
        job: &Job,
        offsets: &[u32],
        mut reply: OverlayInspection,
    ) -> Result<Answer, CrabinaryError> {
        use crate::adapter::{DocumentSymbolsPayload, SelectionRangeItem, SelectionRangesPayload};

        let symbols = self.inspect(job, OverlayQuery::DocumentSymbols, StrListView::EMPTY)?;
        let names = DocumentSymbolsPayload::from_payload_bytes(&symbols.payload)?.0;
        let nodes = SelectionRangesPayload::from_payload_bytes(&reply.payload)?.0;
        let mut result = Vec::with_capacity(nodes.len());
        let mut positions = offsets.iter();
        let mut first = true;
        for (index, mut node) in nodes.into_iter().enumerate() {
            if first {
                let offset = positions.next().ok_or_else(invalid)?;
                let name = names.iter().map(|item| &item.selection_span).find(|span| {
                    span.file == job.path
                        && (span.byte_start..span.byte_end).contains(offset)
                        && node.byte_start <= span.byte_start
                        && node.byte_end >= span.byte_end
                        && (node.byte_start, node.byte_end) != (span.byte_start, span.byte_end)
                });
                if let Some(span) = name {
                    result.push(SelectionRangeItem {
                        byte_start: span.byte_start,
                        byte_end: span.byte_end,
                        parent: Some(u32::try_from(result.len() + 1).map_err(|_| invalid())?),
                    });
                }
            }
            first = node.parent.is_none();
            if let Some(parent) = node.parent {
                if usize::try_from(parent).ok() != Some(index + 1) {
                    return Err(invalid());
                }
                node.parent = Some(u32::try_from(result.len() + 1).map_err(|_| invalid())?);
            }
            result.push(node);
        }
        if !first || positions.next().is_some() {
            return Err(invalid());
        }
        reply.payload = SelectionRangesPayload(result).to_payload_bytes()?;
        inspection(job, reply, None)
    }

    fn definition(
        &mut self,
        job: &Job,
        byte_offset: u32,
        rustc_args: StrListView<'_>,
    ) -> Result<Option<crate::adapter::OverlaySpan>, CrabinaryError> {
        let reply = self.inspect(job, OverlayQuery::Definition { byte_offset }, rustc_args)?;
        if matches!(job.op, Operation::References { .. }) && !reply.complete {
            return Err(error(-32_803, "reference declaration is incomplete"));
        }
        Ok(LocationsPayload::from_payload_bytes(&reply.payload)?
            .0
            .pop())
    }

    fn external(&mut self, job: &Job) -> Result<Answer, CrabinaryError> {
        let doc = job.document()?;
        let text = doc.overlay.text();
        let mut writer = WireWriter::clear(&mut self.tx);
        if matches!(job.op, Operation::CodeActions(..)) {
            if job.snapshot.iter().any(|(path, other)| {
                path != &job.path
                    && (!other.synced
                        || !std::fs::read(path)
                            .is_ok_and(|bytes| bytes == other.overlay.text().as_bytes()))
            }) {
                return Err(error(-32_803, "other open documents differ from disk"));
            }
            writer.write_u8(ACTIONS);
            writer.write_str(&job.path)?;
            writer.write_str(text)?;
        } else if matches!(job.op, Operation::Check) {
            writer.write_u8(CHECK);
            writer.write_str(&job.path)?;
        } else {
            ExternalWorkerRequest::Format {
                workspace_root: &job.settings.root,
                document_path: &job.path,
                document_text: text,
                edition: &job.formatter_edition()?,
                rustfmt_path: None,
            }
            .encode(&mut writer)?;
        }
        let mut reader = self.exchange()?;
        if let Operation::CodeActions(start, end) = job.op {
            let inputs = CompilerInputs::decode(&mut self.rx)
                .map_err(|_| error(-32_803, "compiler suggestions unavailable"))?;
            let suggestions = std::str::from_utf8(&self.rx).map_err(|_| invalid())?;
            return Ok(Answer::Actions(
                action_edits(suggestions, &job.path, text, start..end)?,
                inputs,
            ));
        }
        let reply = ExternalWorkerResponse::decode(&mut reader)?;
        reader.finish()?;
        match (&job.op, reply) {
            (
                Operation::Format,
                ExternalWorkerResponse::Formatted {
                    exit_code: 0,
                    formatted_text,
                    ..
                },
            ) => {
                let range = range(
                    &doc.index,
                    text,
                    0,
                    u32::try_from(text.len()).map_err(|_| invalid())?,
                )?;
                Ok(Answer::Json(
                    json!([{"range":range,"newText":formatted_text}]),
                ))
            }
            (
                Operation::Check,
                ExternalWorkerResponse::BuildScriptRan {
                    exit_code, stdout, ..
                },
            ) => {
                let Some(items) = saved_diagnostics(exit_code, &stdout, Path::new(&job.path))?
                else {
                    return Ok(Answer::Json(json!(null)));
                };
                Ok(Answer::Json(diagnostics(doc, items)?))
            }
            _ => Err(error(-32_803, "external operation failed")),
        }
    }
}
