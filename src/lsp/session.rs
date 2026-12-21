use std::collections::{HashMap, HashSet, VecDeque};
use std::io::{self, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::mpsc::{Receiver, RecvTimeoutError, SyncSender, TrySendError, sync_channel};
use std::sync::{Arc, Mutex, Weak};
use std::time::{Duration, Instant};

use sonic_rs::{JsonContainerTrait, JsonValueTrait, Value, json};

use super::WorkerRole;
use super::lifecycle::{Circuit, Context, DocumentState, Failure, Id, Phase, Record, Requests};
use super::protocol::{
    change, error, invalid, offset, offsets, path, read_message, reply, send, uri,
};
use super::responses::{Answer, Destinations, actions, rename, stale};
use super::workers::{Job, Operation, Process};
use crate::adapter::{SEMANTIC_TOKEN_TYPES, TrustGrant, UnsavedOverlay, WorkspaceTrust};
use crate::error::CrabinaryError;
use crate::syntax::Documents;

const MAX_PENDING: usize = 256;
pub(super) const EVENT_BACKLOG: usize = 32;
const AGE: Duration = Duration::from_millis(200);
const EXIT_BEFORE_SHUTDOWN: &str = "exit before shutdown";

#[derive(Default)]
pub(super) struct Features {
    pub(super) tokens: Vec<&'static str>,
    pub(super) fold_limit: Option<usize>,
    pub(super) line_only: bool,
    actions: bool,
}

impl Features {
    fn negotiate(text: &Value) -> Self {
        let semantic = &text["semanticTokens"];
        let full = &semantic["requests"]["full"];
        let supports = |values: &Value, name: &str| {
            values
                .as_array()
                .is_some_and(|items| items.iter().any(|item| item.as_str() == Some(name)))
        };
        let tokens = if (full.as_bool() == Some(true) || full.is_object())
            && supports(&semantic["formats"], "relative")
        {
            SEMANTIC_TOKEN_TYPES
                .iter()
                .copied()
                .filter(|name| supports(&semantic["tokenTypes"], name))
                .collect()
        } else {
            Vec::new()
        };
        let folding = &text["foldingRange"];
        let kinds = &text["codeAction"]["codeActionLiteralSupport"]["codeActionKind"]["valueSet"];
        Self {
            tokens,
            line_only: folding["lineFoldingOnly"].as_bool() == Some(true),
            fold_limit: folding["rangeLimit"]
                .as_u64()
                .and_then(|n| n.try_into().ok()),
            actions: supports(kinds, "quickfix") || supports(kinds, ""),
        }
    }
}

pub(super) struct Settings {
    pub root: String,
    pub trust: WorkspaceTrust,
    pub(super) check_on_save: bool,
    pub(super) pull: bool,
    pub(super) versioned_edits: bool,
    pub(super) features: Features,
}

impl Settings {
    fn negotiate(params: &Value) -> Result<Self, CrabinaryError> {
        let root = match params
            .get("rootUri")
            .filter(|uri| !uri.is_null())
            .or_else(|| params["workspaceFolders"].as_array()?.first()?.get("uri"))
        {
            Some(uri) => path(uri)?,
            None => std::env::current_dir()
                .map_err(|e| CrabinaryError::io("workspace directory", e))?
                .into_os_string()
                .into_string()
                .map_err(|_| invalid())?,
        };
        let root = Path::new(&root)
            .canonicalize()
            .map_err(|_| invalid())?
            .into_os_string()
            .into_string()
            .map_err(|_| invalid())?;
        let options = &params["initializationOptions"];
        let trust = if options["trusted"].as_bool() == Some(true) {
            WorkspaceTrust::Trusted(TrustGrant::full(PathBuf::from(&root)))
        } else {
            WorkspaceTrust::Untrusted
        };
        let capabilities = &params["capabilities"];
        if let Some(encodings) = capabilities["general"].get("positionEncodings")
            && !encodings.as_array().is_some_and(|values| {
                values
                    .iter()
                    .any(|encoding| encoding.as_str() == Some("utf-16"))
            })
        {
            return Err(error(-32_602, "UTF-16 positions are required"));
        }
        Ok(Self {
            root,
            trust,
            check_on_save: options["checkOnSave"].as_bool() == Some(true),
            pull: capabilities["textDocument"]["diagnostic"].is_object(),
            features: Features::negotiate(&capabilities["textDocument"]),
            versioned_edits: capabilities["workspace"]["workspaceEdit"]["documentChanges"]
                .as_bool()
                == Some(true),
        })
    }

    pub(super) fn fingerprint(&self) -> u64 {
        let mut hasher = blake3::Hasher::new();
        hasher.update(&(self.root.len() as u64).to_le_bytes());
        hasher.update(self.root.as_bytes());
        hasher.update(&[
            u8::from(self.trust.is_trusted()),
            u8::from(self.check_on_save),
            u8::from(self.pull),
            u8::from(self.versioned_edits),
        ]);
        let digest = hasher.finalize();
        let mut bytes = [0u8; 8];
        bytes.copy_from_slice(&digest.as_bytes()[..8]);
        u64::from_le_bytes(bytes)
    }

    fn quick_fixes(&self) -> bool {
        self.versioned_edits && self.trust.is_trusted() && self.features.actions
    }

    fn capabilities(&self) -> Value {
        let mut capabilities = json!({
            "positionEncoding":"utf-16", "textDocumentSync":{"openClose":true,"change":2,"save":true},
            "documentSymbolProvider":true,"definitionProvider":true,"hoverProvider":true,
            "completionProvider":{"triggerCharacters":[".",":"]},"referencesProvider":true,
            "signatureHelpProvider":{"triggerCharacters":["(",","]},
            "foldingRangeProvider":true,"selectionRangeProvider":true,
            "workspaceSymbolProvider":true,"inlayHintProvider":true,
            "documentFormattingProvider":self.trust.is_trusted()
        });
        if !self.features.tokens.is_empty() {
            capabilities["semanticTokensProvider"] = json!({
                "legend":{"tokenTypes":self.features.tokens,"tokenModifiers":[]},"full":true
            });
        }
        if self.quick_fixes() {
            capabilities["codeActionProvider"] = json!({"codeActionKinds":["quickfix"]});
        }
        if self.pull {
            capabilities["diagnosticProvider"] =
                json!({"interFileDependencies":true,"workspaceDiagnostics":false});
        }
        if self.versioned_edits {
            capabilities["renameProvider"] = json!({"prepareProvider":true});
        }
        json!({"capabilities":capabilities,"serverInfo":{"name":"crabinary","version":env!("CARGO_PKG_VERSION")}})
    }
}

pub(super) enum Event {
    #[cfg(test)]
    Input(Vec<u8>),
    Message(Value, Option<(Id, Arc<AtomicBool>)>),
    Wake,
    Exit,
    Closed,
    Finished {
        role: WorkerRole,
        generation: u64,
        seq: u64,
        result: Result<Answer, CrabinaryError>,
    },
}

enum Worker {
    Process(Process),
    #[cfg(test)]
    Scripted,
}

impl Worker {
    #[cfg(not(test))]
    fn submit(&self, job: &Arc<Job>) -> Result<(), CrabinaryError> {
        let Self::Process(process) = self;
        process.submit(job)
    }

    #[cfg(test)]
    fn submit(
        &self,
        role: WorkerRole,
        generation: u64,
        job: &Arc<Job>,
        submitted: &mut VecDeque<(WorkerRole, u64, Arc<Job>)>,
    ) -> Result<(), CrabinaryError> {
        match self {
            Self::Process(process) => process.submit(job),
            Self::Scripted => {
                submitted.push_back((role, generation, Arc::clone(job)));
                Ok(())
            }
        }
    }
}

#[derive(Default)]
struct Lane {
    generation: u64,
    revision: u64,
    process: Option<Worker>,
    running: Option<(Arc<Job>, Instant)>,
}

struct SavedReport {
    pinned: Destinations,
    items: Value,
    overlay: Arc<UnsavedOverlay>,
}

pub(super) struct SessionSupervisor<W> {
    pub(super) output: W,
    events: SyncSender<Event>,
    pub(super) settings: Option<Arc<Settings>>,
    shutdown: bool,
    docs: Documents,
    lost_versions: HashMap<String, i32>,
    pub(super) requests: Requests,
    background: u64,
    refresh_after: Option<String>,
    received: u64,
    processed_document_epoch: u64,
    overflow: Arc<Mutex<Overflow>>,
    cancellation_pending: Arc<AtomicBool>,
    revision: u64,
    queue: VecDeque<Arc<Job>>,
    destinations: HashMap<u64, Destinations>,
    saved: HashMap<String, SavedReport>,
    lanes: HashMap<WorkerRole, Lane>,
    circuit: Circuit,
    #[cfg(test)]
    pub(super) scripted: bool,
    #[cfg(test)]
    pub(super) submitted: VecDeque<(WorkerRole, u64, Arc<Job>)>,
    pub(super) clock_offset: Duration,
}

fn request_id(value: &Value) -> Option<Id> {
    value
        .as_i64()
        .map(Id::Number)
        .or_else(|| value.as_str().map(|s| Id::String(s.to_owned())))
}

fn decode(
    bytes: &[u8],
    output: &mut impl Write,
) -> Result<Option<(Value, Option<Id>)>, CrabinaryError> {
    let Ok(message) = sonic_rs::from_slice::<Value>(bytes) else {
        send(output, &reply(None, Err(error(-32_700, "invalid JSON"))))?;
        return Ok(None);
    };
    let id = message.get("id").and_then(request_id);
    if message["jsonrpc"].as_str() != Some("2.0")
        || message["method"].as_str().is_none_or(str::is_empty)
        || (message.get("id").is_some() && id.is_none())
    {
        send(
            output,
            &reply(id.as_ref(), Err(error(-32_600, "invalid request"))),
        )?;
        return Ok(None);
    }
    Ok(Some((message, id)))
}

fn version(doc: &Value) -> Result<i32, CrabinaryError> {
    doc["version"]
        .as_i64()
        .and_then(|n| i32::try_from(n).ok())
        .ok_or_else(invalid)
}

impl<W: Write> SessionSupervisor<W> {
    pub(super) fn new(output: W, events: SyncSender<Event>) -> Self {
        Self {
            output,
            events,
            settings: None,
            shutdown: false,
            docs: Documents::default(),
            lost_versions: HashMap::new(),
            requests: Requests::default(),
            background: 0,
            refresh_after: None,
            received: 0,
            processed_document_epoch: 0,
            overflow: Arc::default(),
            cancellation_pending: Arc::default(),
            revision: 0,
            queue: VecDeque::new(),
            destinations: HashMap::new(),
            saved: HashMap::new(),
            lanes: HashMap::new(),
            circuit: Circuit::default(),
            #[cfg(test)]
            scripted: false,
            #[cfg(test)]
            submitted: VecDeque::new(),
            clock_offset: Duration::default(),
        }
    }

    #[cfg(test)]
    pub(super) fn scripted(output: W, events: SyncSender<Event>) -> Self {
        Self {
            scripted: true,
            ..Self::new(output, events)
        }
    }

    fn respond(
        &mut self,
        id: &Id,
        result: Result<Value, CrabinaryError>,
    ) -> Result<(), CrabinaryError> {
        if matches!(id, Id::Background(_)) {
            return Ok(());
        }
        send(&mut self.output, &reply(Some(id), result))
    }

    fn respond_fenced(
        &mut self,
        id: &Id,
        result: Result<Value, CrabinaryError>,
        document_epoch: u64,
    ) -> Result<(), CrabinaryError> {
        let is_stale = {
            let overflow = self
                .overflow
                .lock()
                .map_err(|_| CrabinaryError::Cancelled)?;
            overflow.document_epoch != document_epoch || overflow.identity_unknown()
        };
        if is_stale {
            self.respond(id, Err(stale()))
        } else {
            self.respond(id, result)
        }
    }

    fn log(&mut self, message: &str) -> Result<(), CrabinaryError> {
        send(
            &mut self.output,
            &json!({"jsonrpc":"2.0","method":"window/logMessage","params":{"type":2,"message":message}}),
        )
    }

    #[cfg(test)]
    pub(super) fn receive(&mut self, bytes: &[u8]) -> Result<bool, CrabinaryError> {
        let Some((message, id)) = decode(bytes, &mut self.output)? else {
            return Ok(true);
        };
        self.handle(&message, id.map(|id| (id, Arc::default())))
    }

    fn handle(
        &mut self,
        message: &Value,
        ticket: Option<(Id, Arc<AtomicBool>)>,
    ) -> Result<bool, CrabinaryError> {
        if let Ok(mut overflow) = self.overflow.lock() {
            overflow.prune_epochs(self.received);
        }
        let method = message["method"].as_str().unwrap_or_default();
        let params = &message["params"];
        if let Some((id, cancelled)) = ticket {
            match self.request(&id, method, params) {
                Ok(None) if cancelled.load(Ordering::Acquire) => self.cancel(&id)?,
                Ok(None) => self.requests.watch(&id, cancelled),
                Ok(Some(value)) => self.respond(&id, Ok(value))?,
                Err(err) => self.respond(&id, Err(err))?,
            }
        } else if method == "exit" {
            return if self.shutdown {
                Ok(false)
            } else {
                Err(error(-32_600, EXIT_BEFORE_SHUTDOWN))
            };
        } else {
            self.notification(method, params)?;
        }
        Ok(true)
    }

    fn withdraw_push_diagnostics(&mut self, file: &str) -> Result<bool, CrabinaryError> {
        if self
            .settings
            .as_ref()
            .is_some_and(|settings| !settings.pull)
            && self.docs.open.get(file).is_some_and(|doc| !doc.synced)
        {
            self.publish(file, None, &json!([]))?;
            return Ok(true);
        }
        Ok(false)
    }

    fn notification(&mut self, method: &str, params: &Value) -> Result<(), CrabinaryError> {
        let mut withdrew = false;
        if !self.shutdown && self.settings.is_some() {
            match self.dispatch_notification(method, params) {
                Ok(()) => return Ok(()),
                Err(err @ CrabinaryError::Io { .. }) => return Err(err),
                Err(_) => {
                    self.log("Document update rejected; send full text to resynchronize")?;
                    if let Ok(file) = path(&params["textDocument"]["uri"]) {
                        withdrew = self.withdraw_push_diagnostics(&file)?;
                    }
                }
            }
        }
        if method == "textDocument/didOpen"
            && let Ok(file) = path(&params["textDocument"]["uri"])
        {
            if !self.docs.open.contains_key(&file) {
                self.forget_open(&file)?;
            } else if !self.shutdown {
                if let Some(doc) = Arc::make_mut(&mut self.docs.open).get_mut(&file) {
                    doc.synced = false;
                }
                if !withdrew {
                    let _ = self.withdraw_push_diagnostics(&file)?;
                }
            }
        }
        Ok(())
    }

    fn request(
        &mut self,
        id: &Id,
        method: &str,
        params: &Value,
    ) -> Result<Option<Value>, CrabinaryError> {
        if self.shutdown {
            return Err(error(-32_600, "server has shut down"));
        }
        if method == "initialize" {
            if self.settings.is_some() {
                return Err(error(-32_600, "already initialized"));
            }
            let settings = Settings::negotiate(params)?;
            let result = settings.capabilities();
            self.settings = Some(Arc::new(settings));
            return Ok(Some(result));
        }
        let settings = self
            .settings
            .as_ref()
            .ok_or_else(|| error(-32_002, "server not initialized"))?;
        if method == "shutdown" {
            self.shutdown = true;
            self.queue.clear();
            self.refresh_after = None;
            self.destinations.clear();
            self.saved.clear();
            self.lanes.clear();
            for live in self.requests.drain() {
                if !matches!(live, Id::Background(_)) {
                    send(
                        &mut self.output,
                        &reply(Some(&live), Err(CrabinaryError::Cancelled)),
                    )?;
                }
            }
            return Ok(Some(json!(null)));
        }
        if method == "workspace/symbol" {
            let query = params["query"].as_str().ok_or_else(invalid)?;
            self.workspace_symbols(id, query)?;
            return Ok(None);
        }
        let method = method.strip_prefix("textDocument/").ok_or_else(unknown)?;
        let file = path(&params["textDocument"]["uri"])?;
        let doc = self.docs.open.get(&file).ok_or_else(invalid)?;
        if !doc.synced {
            return Err(stale());
        }
        let op = operation(method, params, doc, settings)?;
        if matches!(op, Operation::CodeActions(..))
            && let Some(only) = params["context"].get("only")
            && !only
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .any(|kind| matches!(kind.as_str(), Some("" | "quickfix")))
        {
            return Ok(Some(json!([])));
        }
        let previous_result_id = if matches!(&op, Operation::Diagnostic) {
            params["previousResultId"].as_str().map(str::to_owned)
        } else {
            None
        };
        self.enqueue(id.clone(), file, op, previous_result_id)?;
        Ok(None)
    }

    fn workspace_symbols(&mut self, id: &Id, query: &str) -> Result<(), CrabinaryError> {
        let op = Operation::WorkspaceSymbols(query.into());
        if let Some((file, _)) = self.docs.open.iter().find(|(_, doc)| doc.synced) {
            return self.enqueue(id.clone(), file.clone(), op, None);
        }
        if !self.docs.open.is_empty() {
            return Err(stale());
        }
        let root = Path::new(&self.settings.as_ref().ok_or_else(invalid)?.root);
        let file = ["src/lib.rs", "src/main.rs", "lib.rs", "main.rs"]
            .iter()
            .map(|name| root.join(name))
            .find(|file| file.is_file())
            .ok_or_else(|| error(-32_803, "no current workspace target for analysis"))?;
        let file = file.to_str().ok_or_else(invalid)?;
        let source = super::responses::closed_source(root, file)?;
        self.docs.open(file.into(), 0, source)?;
        let result = self.enqueue(id.clone(), file.into(), op, None);
        self.docs.close(file);
        result
    }

    fn cancel(&mut self, id: &Id) -> Result<(), CrabinaryError> {
        if let Some(seq) = self.requests.cancel(id) {
            self.queue.retain(|job| job.seq != seq);
            self.destinations.remove(&seq);
            self.respond(id, Err(CrabinaryError::Cancelled))?;
        }
        Ok(())
    }

    fn checkpoint(&mut self) -> Result<(), CrabinaryError> {
        if !self.cancellation_pending.swap(false, Ordering::AcqRel) {
            return Ok(());
        }
        while let Some(id) = self.requests.cancelled() {
            self.cancel(&id)?;
        }
        Ok(())
    }

    fn forget_open(&self, file: &str) -> Result<(), CrabinaryError> {
        let mut overflow = self
            .overflow
            .lock()
            .map_err(|_| CrabinaryError::Cancelled)?;
        if overflow
            .opened
            .get(file)
            .is_some_and(|seq| *seq <= self.received)
        {
            overflow.opened.remove(file);
        }
        Ok(())
    }

    fn open_identity_unknown(&self) -> Result<bool, CrabinaryError> {
        let overflow = self
            .overflow
            .lock()
            .map_err(|_| CrabinaryError::Cancelled)?;
        Ok(overflow.identity_unknown())
    }

    fn forget_unknown(&self, file: &str) -> Result<(), CrabinaryError> {
        let mut overflow = self
            .overflow
            .lock()
            .map_err(|_| CrabinaryError::Cancelled)?;
        let id = blake3::hash(file.as_bytes());
        if overflow
            .untracked
            .get(&id)
            .is_some_and(|after| *after < self.received)
        {
            overflow.untracked.remove(&id);
        }
        Ok(())
    }

    fn resynchronize(&mut self) -> Result<(), CrabinaryError> {
        let (lost, reopen, restart, drained_epoch) = {
            let mut overflow = self
                .overflow
                .lock()
                .map_err(|_| CrabinaryError::Cancelled)?;
            if overflow.after != Some(self.received) {
                return Ok(());
            }
            if self.shutdown || self.settings.is_none() {
                *overflow = Overflow::default();
                return Ok(());
            }
            let (lost, reopen) = overflow.drain(self.received);
            let drained_epoch = overflow.document_epoch;
            overflow.epoch_history.clear();
            (lost, reopen, overflow.restart_required, drained_epoch)
        };
        self.processed_document_epoch = drained_epoch;
        self.revision += 1;
        self.saved.clear();
        let mut needs_text = false;
        for (file, update) in lost {
            needs_text |= self.recover_document(&file, &update)?;
        }
        if restart && reopen {
            self.log("Too many untracked documents; restart the session before editing")?;
        } else if reopen {
            self.log("Document update queue full; reopen lost documents")?;
        }
        if needs_text {
            self.log("Document update queue full; send full text to resynchronize")?;
        }
        Ok(())
    }

    fn recover_document(
        &mut self,
        file: &str,
        update: &LostUpdate,
    ) -> Result<bool, CrabinaryError> {
        let was_open = self.docs.open.contains_key(file);
        match *update {
            LostUpdate::Close => {
                if was_open {
                    self.close(file)?;
                }
                return Ok(false);
            }
            LostUpdate::Open(version) => {
                self.lost_versions.remove(file);
                if self.docs.open(file.into(), version, String::new()).is_err() {
                    self.forget_open(file)?;
                    self.close(file)?;
                    self.log("Document open failed; reopen the document")?;
                    return Ok(false);
                }
            }
            LostUpdate::Change(_) if !was_open => return Ok(false),
            LostUpdate::Change(Some(version)) => {
                let last = self.lost_versions.entry(file.into()).or_insert(version);
                *last = (*last).max(version);
            }
            LostUpdate::Change(None) => {}
        }
        if let Some(doc) = Arc::make_mut(&mut self.docs.open).get_mut(file) {
            doc.synced = false;
        }
        if was_open
            && self
                .settings
                .as_ref()
                .is_some_and(|settings| !settings.pull)
        {
            self.publish(file, None, &json!([]))?;
        }
        Ok(true)
    }

    fn dispatch_notification(
        &mut self,
        method: &str,
        params: &Value,
    ) -> Result<(), CrabinaryError> {
        match method {
            "$/cancelRequest" => {
                if let Some(id) = request_id(&params["id"]) {
                    self.cancel(&id)?;
                }
            }
            "initialized" => {
                if self
                    .settings
                    .as_ref()
                    .is_some_and(|s| !s.trust.is_trusted())
                {
                    self.log(
                        "Untrusted workspace: project tools and procedural macros are disabled",
                    )?;
                }
            }
            "textDocument/didOpen"
            | "textDocument/didChange"
            | "textDocument/didSave"
            | "textDocument/didClose" => self.update(method, params)?,
            _ => {}
        }
        Ok(())
    }

    fn close(&mut self, file: &str) -> Result<(), CrabinaryError> {
        self.lost_versions.remove(file);
        self.docs.close(file);
        if self
            .settings
            .as_ref()
            .is_some_and(|settings| !settings.pull)
        {
            self.publish(file, None, &json!([]))?;
            self.refresh_after = Some(String::new());
        }
        Ok(())
    }

    fn update(&mut self, method: &str, params: &Value) -> Result<(), CrabinaryError> {
        self.revision += 1;
        let doc = &params["textDocument"];
        let file = path(&doc["uri"])?;
        if method != "textDocument/didSave" {
            self.saved.remove(&file);
        }
        let settings = Arc::clone(self.settings.as_ref().ok_or_else(invalid)?);
        match method {
            "textDocument/didOpen" => {
                self.docs
                    .open(
                        file.clone(),
                        version(doc)?,
                        doc["text"].as_str().ok_or_else(invalid)?.to_owned(),
                    )
                    .map_err(|_| invalid())?;
                self.forget_unknown(&file)?;
            }
            "textDocument/didChange" => self.apply_changes(&file, doc, params)?,
            "textDocument/didClose" => {
                if !self.docs.open.contains_key(&file) {
                    self.forget_unknown(&file)?;
                }
                self.forget_open(&file)?;
                return self.close(&file);
            }
            "textDocument/didSave" => {
                if settings.check_on_save
                    && settings.trust.is_trusted()
                    && self.docs.open.get(&file).is_some_and(|doc| doc.synced)
                {
                    self.background(file, Operation::Check)?;
                }
                return Ok(());
            }
            _ => return Err(invalid()),
        }
        self.lost_versions.remove(&file);
        if !settings.pull {
            self.refresh_after = Some(String::new());
        }
        Ok(())
    }

    fn apply_changes(
        &mut self,
        file: &str,
        doc: &Value,
        params: &Value,
    ) -> Result<(), CrabinaryError> {
        let Ok(version) = version(doc) else {
            if let Some(document) = Arc::make_mut(&mut self.docs.open).get_mut(file) {
                document.synced = false;
            }
            return Err(invalid());
        };
        if self
            .lost_versions
            .get(file)
            .is_some_and(|&last| version <= last)
        {
            return Err(invalid());
        }
        let changes = params["contentChanges"]
            .as_array()
            .filter(|items| items.len() <= crate::syntax::MAX_CHANGES)
            .ok_or_else(invalid)
            .and_then(|items| items.iter().map(change).collect::<Result<Vec<_>, _>>());
        let mut docs = std::mem::take(&mut self.docs);
        let result = docs.change_with_checkpoint(
            file,
            version,
            changes.as_deref().unwrap_or_default(),
            || self.checkpoint(),
        );
        self.docs = docs;
        result
    }

    fn publish(
        &mut self,
        file: &str,
        version: Option<i32>,
        items: &Value,
    ) -> Result<(), CrabinaryError> {
        let mut params = json!({"uri":uri(file),"diagnostics":items});
        if let Some(version) = version {
            params["version"] = json!(version);
        }
        send(
            &mut self.output,
            &json!({"jsonrpc":"2.0","method":"textDocument/publishDiagnostics","params":params}),
        )
    }

    fn clear_diagnostics(&mut self, job: &Job) -> Result<(), CrabinaryError> {
        if let Ok(doc) = job.document() {
            let version = doc.overlay.version();
            self.publish(&job.path, Some(version), &json!([]))?;
        }
        Ok(())
    }

    fn note_check_dropped(&self) {
        if let Ok(mut overflow) = self.overflow.lock() {
            overflow.checks_dropped = true;
        }
    }

    fn report_dropped_check(&mut self) -> Result<(), CrabinaryError> {
        let Some(settings) = self.settings.clone() else {
            return Ok(());
        };
        if self.shutdown {
            return Ok(());
        }
        {
            let mut overflow = self
                .overflow
                .lock()
                .map_err(|_| CrabinaryError::Cancelled)?;
            if overflow.identity_unknown()
                || !overflow.checks_dropped
                || overflow.opened.values().any(|seq| *seq > self.received)
            {
                return Ok(());
            }
            overflow.checks_dropped = false;
        }
        if settings.check_on_save && settings.trust.is_trusted() {
            self.log("Check-on-save dropped while overloaded; save again after queue drains")?;
        }
        Ok(())
    }

    fn background(&mut self, file: String, op: Operation) -> Result<(), CrabinaryError> {
        self.background += 1;
        self.queue.retain(|job| {
            if matches!(job.id, Id::Background(_)) && job.path == file && job.op.role() == op.role()
            {
                self.requests.cancel(&job.id);
                self.destinations.remove(&job.seq);
                return false;
            }
            true
        });
        let is_check = matches!(op, Operation::Check);
        match self.enqueue(Id::Background(self.background), file, op, None) {
            Ok(()) => Ok(()),
            Err(err) if !matches!(err, CrabinaryError::Protocol { .. }) => Err(err),
            Err(_) => {
                if is_check {
                    self.note_check_dropped();
                }
                Ok(())
            }
        }
    }

    fn enqueue(
        &mut self,
        id: Id,
        path: String,
        op: Operation,
        previous_result_id: Option<String>,
    ) -> Result<(), CrabinaryError> {
        if self.queue.len() >= MAX_PENDING {
            return Err(error(-32_802, "request queue full"));
        }
        let processed = self.processed_document_epoch;
        let document_epoch = {
            let mut overflow = self
                .overflow
                .lock()
                .map_err(|_| CrabinaryError::Cancelled)?;
            if ingress_fenced(&op) && overflow.identity_unknown() {
                return Err(stale());
            }
            overflow.epoch_at(self.received).unwrap_or(processed)
        };
        self.processed_document_epoch = document_epoch;
        let settings = Arc::clone(self.settings.as_ref().ok_or_else(invalid)?);
        if matches!(op, Operation::References { .. })
            && self.docs.open.values().any(|doc| !doc.synced)
        {
            return Err(error(-32_803, "open documents need resynchronization"));
        }
        let destinations = match op {
            Operation::Rename(..)
            | Operation::CodeActions(..)
            | Operation::References { .. }
            | Operation::Format => Some(Destinations::capture(
                Path::new(&settings.root),
                &self.docs.open,
                &op,
            )?),
            Operation::Check => Destinations::check(&settings, &self.docs.open).ok(),
            _ => None,
        };
        let context = self.context(previous_result_id, document_epoch);
        let seq = self
            .requests
            .accept_with(id.clone(), context)
            .ok_or_else(|| error(-32_600, "duplicate request id"))?;
        if let Some(pinned) = destinations {
            self.destinations.insert(seq, pinned);
        }
        self.queue.push_back(Arc::new(Job {
            id,
            seq,
            path,
            op,
            settings,
            snapshot: Arc::clone(&self.docs.open),
            revision: self.revision,
            submitted: Instant::now(),
        }));
        Ok(())
    }

    fn context(&self, previous_result_id: Option<String>, document_epoch: u64) -> Context {
        let settings = self.settings.as_ref().map_or(0, |s| s.fingerprint());
        let documents = self
            .docs
            .open
            .iter()
            .map(|(path, doc)| DocumentState {
                path: path.clone(),
                version: doc.overlay.version(),
                generation: doc.overlay.document_generation(),
            })
            .collect();
        Context {
            documents,
            settings,
            previous_result_id,
            document_epoch,
        }
    }

    pub(super) fn schedule(&mut self) -> Result<(), CrabinaryError> {
        self.report_dropped_check()?;
        self.supersede()?;
        loop {
            self.queue_refresh()?;
            let Some(job) = self.next_job() else {
                return Ok(());
            };
            self.schedule_job(&job)?;
        }
    }

    fn queue_refresh(&mut self) -> Result<(), CrabinaryError> {
        use std::ops::Bound::{Excluded, Unbounded};

        let Some(after) = self.refresh_after.as_deref() else {
            return Ok(());
        };
        if self.queue.len() >= MAX_PENDING
            || self.queue.iter().any(|job| {
                matches!(job.id, Id::Background(_)) && matches!(job.op, Operation::Diagnostic)
            })
        {
            return Ok(());
        }
        if self.open_identity_unknown()? {
            return Ok(());
        }
        let next = self
            .docs
            .open
            .range::<str, _>((Excluded(after), Unbounded))
            .find(|(_, doc)| doc.synced)
            .map(|(file, _)| file.clone());
        self.refresh_after.clone_from(&next);
        if let Some(file) = next {
            self.background(file, Operation::Diagnostic)?;
        }
        Ok(())
    }

    fn supersede(&mut self) -> Result<(), CrabinaryError> {
        let lanes = &self.lanes;
        let mut superseded = Vec::new();
        self.queue.retain(|job| {
            let role = job.op.role();
            let old = (matches!(job.op, Operation::Diagnostic)
                && matches!(job.id, Id::Background(_))
                && !Arc::ptr_eq(&job.snapshot, &self.docs.open))
                || (role == WorkerRole::Semantic
                    && lanes
                        .get(&role)
                        .is_some_and(|lane| job.revision < lane.revision));
            if old {
                superseded.push(Arc::clone(job));
            }
            !old
        });
        for job in superseded {
            self.requests.cancel(&job.id);
            self.destinations.remove(&job.seq);
            self.respond(&job.id, Err(stale()))?;
        }
        Ok(())
    }

    fn schedule_job(&mut self, job: &Arc<Job>) -> Result<(), CrabinaryError> {
        let role = job.op.role();
        let generation = {
            let lane = self.lanes.entry(role).or_default();
            if lane.process.is_none() {
                lane.generation += 1;
            }
            lane.generation
        };
        self.requests.dispatch(&job.id, job.seq, generation);
        if self.circuit.isolated(|| job.failure_key()) {
            self.destinations.remove(&job.seq);
            if self
                .requests
                .failure(&job.id, job.seq, generation, Failure::Isolated)
                .is_none()
            {
                return Ok(());
            }
            return self.worker_failure(job, "operation isolated after repeated failure");
        }
        let Some(lane) = self.lanes.get_mut(&role) else {
            return Ok(());
        };
        lane.running = Some((Arc::clone(job), Instant::now()));
        lane.revision = job.revision;
        let needs_spawn = lane.process.is_none();
        let submitted = if needs_spawn {
            match self.spawn_worker(role, generation, job) {
                Ok(worker) => {
                    {
                        let Some(lane) = self.lanes.get_mut(&role) else {
                            return Ok(());
                        };
                        lane.process = Some(worker);
                    }
                    self.submit(role, generation, job)
                }
                Err(err) => Some(Err(err)),
            }
        } else {
            self.submit(role, generation, job)
        };
        if let Some(Err(err)) = submitted {
            self.finished(role, generation, job.seq, Err(err))?;
        }
        Ok(())
    }

    #[cfg(not(test))]
    fn submit(
        &self,
        role: WorkerRole,
        _generation: u64,
        job: &Arc<Job>,
    ) -> Option<Result<(), CrabinaryError>> {
        let worker = self.lanes.get(&role)?.process.as_ref()?;
        Some(worker.submit(job))
    }

    #[cfg(test)]
    fn submit(
        &mut self,
        role: WorkerRole,
        generation: u64,
        job: &Arc<Job>,
    ) -> Option<Result<(), CrabinaryError>> {
        let worker = self.lanes.get(&role)?.process.as_ref()?;
        Some(worker.submit(role, generation, job, &mut self.submitted))
    }

    fn spawn_worker(
        &mut self,
        role: WorkerRole,
        generation: u64,
        job: &Arc<Job>,
    ) -> Result<Worker, CrabinaryError> {
        #[cfg(test)]
        {
            if self.scripted {
                return Ok(Worker::Scripted);
            }
        }
        Process::spawn(role, generation, &job.settings, self.events.clone()).map(Worker::Process)
    }

    fn next_job(&mut self) -> Option<Arc<Job>> {
        let index = self
            .queue
            .iter()
            .enumerate()
            .filter(|(_, job)| {
                self.lanes
                    .get(&job.op.role())
                    .is_none_or(|lane| lane.running.is_none())
            })
            .min_by_key(|(_, job)| {
                matches!(job.id, Id::Background(_)) && job.submitted.elapsed() < AGE
            })?
            .0;
        self.queue.remove(index)
    }

    pub(super) fn finished(
        &mut self,
        role: WorkerRole,
        generation: u64,
        seq: u64,
        result: Result<Answer, CrabinaryError>,
    ) -> Result<(), CrabinaryError> {
        let Some(lane) = self.lanes.get_mut(&role) else {
            return Ok(());
        };
        if lane.generation != generation
            || lane.running.as_ref().is_none_or(|(job, _)| job.seq != seq)
        {
            return Ok(());
        }
        let Some((job, _)) = lane.running.take() else {
            return Ok(());
        };
        if result.as_ref().is_err_and(|e| {
            !matches!(e, CrabinaryError::Protocol { .. }) || role == WorkerRole::External
        }) {
            lane.process = None;
            if self.requests.running(&job.id, seq, generation).is_none() {
                return Ok(());
            }
            let failure = if self.circuit.fail(job.failure_key(), self.now()) {
                Failure::Isolated
            } else if role == WorkerRole::External
                || self.queue.len() >= MAX_PENDING
                || !self.current_snapshot(&job)
            {
                Failure::Effect
            } else {
                Failure::Read
            };
            let phase = self.requests.failure(&job.id, seq, generation, failure);
            if phase != Some(Phase::RetryingRead) {
                self.destinations.remove(&seq);
            }
            return match phase {
                Some(Phase::RetryingRead) => {
                    self.queue.push_front(job);
                    Ok(())
                }
                Some(_) => self.worker_failure(&job, "worker failed; analysis incomplete"),
                None => Ok(()),
            };
        }
        let Some(record) = self.requests.finish(&job.id, seq, generation) else {
            return Ok(());
        };
        self.commit(&job, result, &record)
    }

    fn worker_failure(&mut self, job: &Job, message: &'static str) -> Result<(), CrabinaryError> {
        if !matches!(job.id, Id::Background(_)) {
            return self.respond(&job.id, Err(error(-32_803, message)));
        }
        if ingress_fenced(&job.op) && self.open_identity_unknown()? {
            if matches!(job.op, Operation::Diagnostic) && self.current_snapshot(job) {
                return self.push_report(job, None);
            }
            return Ok(());
        }
        if !matches!(job.op, Operation::Diagnostic) {
            return self.log("Background operation failed or is unavailable");
        }
        if !self.current_snapshot(job) {
            return Ok(());
        }
        self.push_report(job, None)
    }

    fn snapshot_matches_current(&self, job: &Job) -> bool {
        self.docs.open.len() == job.snapshot.len()
            && job.snapshot.iter().all(|(file, doc)| {
                self.docs.open.get(file).is_some_and(|current| {
                    current.synced == doc.synced && Arc::ptr_eq(&current.overlay, &doc.overlay)
                })
            })
    }

    fn current_snapshot(&self, job: &Job) -> bool {
        if Arc::ptr_eq(&job.snapshot, &self.docs.open) {
            return true;
        }
        if job.op.role() == WorkerRole::Syntax {
            return self.docs.open.get(&job.path).is_some_and(|current| {
                current.synced
                    && job
                        .snapshot
                        .get(&job.path)
                        .is_some_and(|initial| Arc::ptr_eq(&current.overlay, &initial.overlay))
            });
        }
        matches!(job.op, Operation::WorkspaceSymbols(_))
            && self.docs.open.is_empty()
            && self.revision == job.revision
            && job.document().is_ok_and(|doc| {
                super::responses::closed_source(Path::new(&job.settings.root), &job.path)
                    .is_ok_and(|text| text == doc.overlay.text())
            })
    }

    fn open_identity_withheld(&mut self, job: &Job) -> Result<bool, CrabinaryError> {
        if !ingress_fenced(&job.op) || !self.open_identity_unknown()? {
            return Ok(false);
        }
        if matches!(job.op, Operation::Diagnostic)
            && matches!(job.id, Id::Background(_))
            && !job.settings.pull
        {
            self.refresh_after = Some(String::new());
            self.clear_diagnostics(job)?;
        }
        self.respond(&job.id, Err(stale()))?;
        Ok(true)
    }

    fn commit_check(
        &mut self,
        job: &Job,
        result: Result<Answer, CrabinaryError>,
        destinations: Option<Destinations>,
    ) -> Result<(), CrabinaryError> {
        if self.open_identity_unknown()? {
            self.note_check_dropped();
            if !job.settings.pull && self.snapshot_matches_current(job) {
                self.clear_diagnostics(job)?;
            }
            return Ok(());
        }
        if let (Some(pinned), Ok(Answer::Json(items))) = (destinations, result)
            && items.is_array()
            && self.snapshot_matches_current(job)
            && pinned.saved(&job.snapshot)
            && pinned.current(job)
        {
            if !job.settings.pull {
                self.publish(&job.path, Some(job.document()?.overlay.version()), &items)?;
            }
            self.saved.insert(
                job.path.clone(),
                SavedReport {
                    pinned,
                    items,
                    overlay: Arc::clone(&job.document()?.overlay),
                },
            );
        }
        Ok(())
    }

    fn commit(
        &mut self,
        job: &Job,
        result: Result<Answer, CrabinaryError>,
        record: &Record,
    ) -> Result<(), CrabinaryError> {
        let destinations = self.destinations.remove(&job.seq);
        if matches!(job.op, Operation::Check) {
            return self.commit_check(job, result, destinations);
        }
        if !self.current_snapshot(job) {
            return self.respond(&job.id, Err(stale()));
        }
        if self.open_identity_withheld(job)? {
            return Ok(());
        }
        if matches!(job.op, Operation::Diagnostic) {
            return self.report(job, record, result);
        }
        let mut compiler_inputs = None;
        let result = result.and_then(|answer| match answer {
            Answer::Diagnostics(..) => Err(invalid()),
            Answer::Rename(payload, inputs) => {
                let pinned = destinations.as_ref().ok_or_else(stale)?;
                let edits = payload.as_ref().map_or(&[][..], |p| p.edits.as_slice());
                let validation = pinned.validate_rename(edits, &inputs);
                compiler_inputs = Some(inputs);
                validation?;
                rename(
                    Path::new(&job.settings.root),
                    &job.snapshot,
                    &self.docs.open,
                    payload?,
                )
            }
            Answer::Actions(suggestions, inputs) => {
                compiler_inputs = Some(inputs);
                actions(job, destinations.as_ref().ok_or_else(stale)?, suggestions)
            }
            Answer::References(value, inputs) => {
                compiler_inputs = Some(inputs);
                Ok(value)
            }
            Answer::Json(_)
                if matches!(
                    job.op,
                    Operation::Rename(..)
                        | Operation::CodeActions(..)
                        | Operation::References { .. }
                ) =>
            {
                Err(error(-32_803, "unverified workspace edit"))
            }
            Answer::Json(value) => Ok(value),
        });
        if destinations
            .as_ref()
            .is_some_and(|pinned| !pinned.current(job))
            || compiler_inputs.is_some_and(|inputs| {
                !inputs.current()
                    || !destinations
                        .as_ref()
                        .is_some_and(|pinned| pinned.matches_reads(&job.snapshot, &inputs))
            })
        {
            return self.respond(&job.id, Err(stale()));
        }
        if ingress_fenced(&job.op) {
            return self.respond_fenced(&job.id, result, record.document_epoch);
        }
        self.respond(&job.id, result)
    }

    fn saved_report(&self, job: &Job) -> Option<&SavedReport> {
        self.saved.get(&job.path).filter(|report| {
            job.document()
                .is_ok_and(|doc| Arc::ptr_eq(&report.overlay, &doc.overlay))
                && report.pinned.current(job)
                && report.pinned.saved(&job.snapshot)
        })
    }

    fn push_report(&mut self, job: &Job, result: Option<Answer>) -> Result<(), CrabinaryError> {
        let version = Some(job.document()?.overlay.version());
        if self.open_identity_unknown()? {
            if !job.settings.pull {
                self.refresh_after = Some(String::new());
            }
            return self.publish(&job.path, version, &json!([]));
        }
        let items = match (self.saved_report(job), result) {
            (Some(report), _) => report.items.clone(),
            (None, Some(Answer::Diagnostics(items, _, inputs))) if inputs.current() => items,
            (None, Some(Answer::Json(items))) if items.is_array() => items,
            _ => {
                self.publish(&job.path, version, &json!([]))?;
                return self.log("Compiler diagnostics are incomplete");
            }
        };
        self.publish(&job.path, version, &items)
    }

    fn report(
        &mut self,
        job: &Job,
        record: &Record,
        result: Result<Answer, CrabinaryError>,
    ) -> Result<(), CrabinaryError> {
        if matches!(job.id, Id::Background(_)) {
            return self.push_report(job, result.ok());
        }
        let report = match (self.saved_report(job), result) {
            (Some(report), _) => diagnostic_report(
                job,
                &report.items,
                record,
                &DiagnosticScope::Saved(report.pinned.sources),
            ),
            (None, Ok(Answer::Diagnostics(items, scope, inputs))) => {
                let report =
                    diagnostic_report(job, &items, record, &DiagnosticScope::Overlay(scope));
                if !inputs.current() {
                    return self.respond(&job.id, Err(stale()));
                }
                report
            }
            (None, Err(err)) => Err(err),
            _ => Err(error(-32_803, "missing diagnostic inputs")),
        };
        self.respond(&job.id, report)
    }

    pub(super) fn expire(&mut self) -> Result<(), CrabinaryError> {
        let expired = self
            .lanes
            .iter()
            .filter_map(|(&role, lane)| {
                let (job, start) = lane.running.as_ref()?;
                let seconds = if role == WorkerRole::External { 60 } else { 10 };
                (start.elapsed() >= Duration::from_secs(seconds)).then_some((
                    role,
                    lane.generation,
                    job.seq,
                ))
            })
            .collect::<Vec<_>>();
        for (role, generation, seq) in expired {
            self.finished(role, generation, seq, Err(CrabinaryError::Cancelled))?;
        }
        Ok(())
    }

    fn now(&self) -> Instant {
        Instant::now() + self.clock_offset
    }
}

enum DiagnosticScope {
    Saved(blake3::Hash),
    Overlay(blake3::Hash),
}

fn diagnostic_report(
    job: &Job,
    items: &Value,
    record: &Record,
    scope: &DiagnosticScope,
) -> Result<Value, CrabinaryError> {
    let result_id = diagnostic_result_id(job, record, items, scope)?;
    if record.previous_result_id.as_deref() == Some(result_id.as_str()) {
        Ok(json!({"kind":"unchanged","resultId":result_id}))
    } else {
        Ok(json!({"kind":"full","resultId":result_id,"items":items}))
    }
}

struct DiagnosticValue<'a>(&'a Value);

impl serde::Serialize for DiagnosticValue<'_> {
    fn serialize<S: serde::Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        if let Some(object) = self.0.as_object() {
            let mut fields = object.iter().collect::<Vec<_>>();
            fields.sort_unstable_by_key(|&(name, _)| name);
            serializer.collect_map(
                fields
                    .into_iter()
                    .map(|(name, value)| (name, DiagnosticValue(value))),
            )
        } else if let Some(array) = self.0.as_array() {
            serializer.collect_seq(array.iter().map(DiagnosticValue))
        } else {
            self.0.serialize(serializer)
        }
    }
}

fn hash_bytes(hasher: &mut blake3::Hasher, bytes: &[u8]) {
    hasher.update(&(bytes.len() as u64).to_le_bytes());
    hasher.update(bytes);
}

fn diagnostic_result_id(
    job: &Job,
    record: &Record,
    items: &Value,
    scope: &DiagnosticScope,
) -> Result<String, CrabinaryError> {
    let mut hasher = blake3::Hasher::new();
    hasher.update(b"diagnostics\0compiler\0");
    match scope {
        DiagnosticScope::Saved(inputs) => hasher.update(b"saved\0").update(inputs.as_bytes()),
        DiagnosticScope::Overlay(inputs) => hasher.update(b"overlay\0").update(inputs.as_bytes()),
    };
    let diagnostics = sonic_rs::to_vec(&DiagnosticValue(items)).map_err(|_| invalid())?;
    hash_bytes(&mut hasher, &diagnostics);
    let doc = job.document()?;
    hash_bytes(&mut hasher, job.path.as_bytes());
    hasher.update(&doc.overlay.version().to_le_bytes());
    hasher.update(&doc.overlay.document_generation().to_le_bytes());
    hasher.update(doc.overlay.overlay_hash().as_bytes());
    hasher.update(doc.overlay.base().0.as_bytes());
    hasher.update(&record.settings.to_le_bytes());
    hasher.update(&(record.documents.len() as u64).to_le_bytes());
    for state in &record.documents {
        hash_bytes(&mut hasher, state.path.as_bytes());
        hasher.update(&state.version.to_le_bytes());
        hasher.update(&state.generation.to_le_bytes());
    }
    hasher.update(&(job.snapshot.len() as u64).to_le_bytes());
    for (path, open) in job.snapshot.iter() {
        let overlay = &open.overlay;
        hash_bytes(&mut hasher, path.as_bytes());
        hasher.update(&overlay.version().to_le_bytes());
        hasher.update(&overlay.document_generation().to_le_bytes());
        hasher.update(overlay.overlay_hash().as_bytes());
        hasher.update(overlay.base().0.as_bytes());
    }
    Ok(hasher.finalize().to_string())
}

fn unknown() -> CrabinaryError {
    error(-32_601, "method not found")
}

fn ingress_fenced(op: &Operation) -> bool {
    !matches!(
        op,
        Operation::Symbols | Operation::Folding | Operation::Selection(_)
    )
}

fn operation(
    method: &str,
    params: &Value,
    doc: &crate::syntax::Document,
    settings: &Settings,
) -> Result<Operation, CrabinaryError> {
    let cursor = || offset(doc, &params["position"]);
    Ok(match method {
        "documentSymbol" => Operation::Symbols,
        "foldingRange" => Operation::Folding,
        "selectionRange" => Operation::Selection(
            params["positions"]
                .as_array()
                .ok_or_else(invalid)?
                .iter()
                .map(|pos| offset(doc, pos))
                .collect::<Result<_, _>>()?,
        ),
        "semanticTokens/full" if !settings.features.tokens.is_empty() => Operation::Tokens,
        "inlayHint" => {
            let (start, end) = offsets(doc, &params["range"])?;
            Operation::Hints(start, end)
        }
        "codeAction" if settings.quick_fixes() => {
            let (start, end) = offsets(doc, &params["range"])?;
            params["context"]["diagnostics"]
                .as_array()
                .ok_or_else(invalid)?;
            Operation::CodeActions(start, end)
        }
        "codeAction" => return Err(error(-32_803, "trusted versioned quick fixes unavailable")),
        "diagnostic" if settings.pull => Operation::Diagnostic,
        "definition" => Operation::Definition(cursor()?),
        "hover" => Operation::Hover(cursor()?),
        "completion" => Operation::Completion(cursor()?),
        "references" => Operation::References {
            offset: cursor()?,
            include_declaration: params["context"]["includeDeclaration"]
                .as_bool()
                .unwrap_or(true),
        },
        "prepareRename" if settings.versioned_edits => Operation::Prepare(cursor()?),
        "rename" if settings.versioned_edits => Operation::Rename(
            cursor()?,
            params["newName"].as_str().ok_or_else(invalid)?.into(),
        ),
        "prepareRename" | "rename" => {
            return Err(error(-32_803, "client cannot apply versioned edits"));
        }
        "signatureHelp" => Operation::Signature(cursor()?),
        "formatting" if settings.trust.is_trusted() => Operation::Format,
        _ => return Err(unknown()),
    })
}

fn exit_before_shutdown(err: &CrabinaryError) -> bool {
    matches!(
        err,
        CrabinaryError::Protocol { code: -32_600, message } if message == EXIT_BEFORE_SHUTDOWN
    )
}

enum LostUpdate {
    Open(i32),
    Change(Option<i32>),
    Close,
}

#[derive(Default)]
struct Overflow {
    after: Option<u64>,
    opened: HashMap<String, u64>,
    lost: HashMap<String, LostUpdate>,
    new_opens: HashSet<blake3::Hash>,
    reopen: bool,
    untracked: HashMap<blake3::Hash, u64>,
    restart_required: bool,
    document_epoch: u64,
    epoch_history: VecDeque<(u64, u64)>,
    checks_dropped: bool,
}

impl Overflow {
    fn remember_untracked(&mut self, id: blake3::Hash, admitted: u64) {
        self.reopen = true;
        if self.untracked.len() < MAX_PENDING || self.untracked.contains_key(&id) {
            self.untracked.insert(id, admitted);
        } else {
            self.restart_required = true;
        }
    }

    fn discard_open(&mut self, file: String, doc: &Value, admitted: u64) {
        if !self.opened.contains_key(&file) && !self.lost.contains_key(&file) {
            let id = blake3::hash(file.as_bytes());
            if self.new_opens.len() == EVENT_BACKLOG {
                self.remember_untracked(id, admitted);
                return;
            }
            self.untracked.remove(&id);
            self.new_opens.insert(id);
        }
        let update = if let Ok(version) = version(doc) {
            LostUpdate::Open(version)
        } else {
            self.reopen = true;
            LostUpdate::Open(0)
        };
        self.lost.insert(file, update);
    }

    fn discard(&mut self, message: &Value, opened: Option<String>, admitted: u64) {
        let doc = &message["params"]["textDocument"];
        if let Some(file) = opened {
            self.after = Some(admitted);
            self.discard_open(file, doc, admitted);
            return;
        }
        let method = message["method"].as_str();
        if method == Some("textDocument/didSave") {
            if path(&doc["uri"]).is_ok() {
                self.checks_dropped = true;
            }
            return;
        }
        if !matches!(
            method,
            Some("textDocument/didChange" | "textDocument/didClose")
        ) {
            return;
        }
        let Ok(file) = path(&doc["uri"]) else {
            return;
        };
        if !self.opened.contains_key(&file) && !self.lost.contains_key(&file) {
            if method == Some("textDocument/didClose") {
                self.untracked.remove(&blake3::hash(file.as_bytes()));
            }
            return;
        }
        self.after = Some(admitted);
        if method == Some("textDocument/didClose") {
            if self.new_opens.remove(&blake3::hash(file.as_bytes())) {
                self.lost.remove(&file);
            } else {
                self.lost.insert(file, LostUpdate::Close);
            }
            return;
        }
        let version = version(doc).ok();
        match self.lost.entry(file).or_insert(LostUpdate::Change(None)) {
            LostUpdate::Open(last) => {
                if let Some(version) = version {
                    *last = (*last).max(version);
                }
            }
            LostUpdate::Change(last) => *last = (*last).max(version),
            LostUpdate::Close => {}
        }
    }

    fn drain(&mut self, received: u64) -> (HashMap<String, LostUpdate>, bool) {
        self.after = None;
        self.new_opens.clear();
        let lost = std::mem::take(&mut self.lost);
        for (file, update) in &lost {
            match update {
                LostUpdate::Close => {
                    self.opened.remove(file);
                }
                LostUpdate::Open(_) => {
                    self.opened.insert(file.clone(), received);
                }
                LostUpdate::Change(_) => {}
            }
        }
        (lost, std::mem::take(&mut self.reopen))
    }

    fn record_epoch(&mut self, admitted: u64) {
        self.epoch_history
            .push_back((admitted, self.document_epoch));
    }

    fn prune_epochs(&mut self, admitted: u64) {
        while self
            .epoch_history
            .front()
            .is_some_and(|(seq, _)| *seq < admitted)
        {
            self.epoch_history.pop_front();
        }
    }

    fn epoch_at(&mut self, admitted: u64) -> Option<u64> {
        self.prune_epochs(admitted);
        self.epoch_history
            .front()
            .filter(|(seq, _)| *seq == admitted)
            .map(|(_, epoch)| *epoch)
    }

    fn identity_unknown(&self) -> bool {
        self.restart_required || !self.untracked.is_empty() || !self.lost.is_empty()
    }
}

pub(super) struct Ingress {
    events: SyncSender<Event>,
    tickets: HashMap<Id, Weak<AtomicBool>>,
    admitted: u64,
    overflow: Arc<Mutex<Overflow>>,
    cancellation_pending: Arc<AtomicBool>,
}

impl Ingress {
    pub(super) fn new<W>(events: SyncSender<Event>, session: &SessionSupervisor<W>) -> Self {
        if !session.docs.open.is_empty() {
            let mut overflow = session
                .overflow
                .lock()
                .unwrap_or_else(std::sync::PoisonError::into_inner);
            overflow.opened.extend(
                session
                    .docs
                    .open
                    .keys()
                    .map(|file| (file.clone(), session.received)),
            );
        }
        Self {
            events,
            tickets: HashMap::new(),
            admitted: session.received,
            overflow: Arc::clone(&session.overflow),
            cancellation_pending: Arc::clone(&session.cancellation_pending),
        }
    }

    pub(super) fn admit(
        &mut self,
        bytes: &[u8],
        output: &mut impl Write,
    ) -> Result<bool, CrabinaryError> {
        let Some((message, id)) = decode(bytes, output)? else {
            return Ok(true);
        };
        let method = message["method"].as_str().unwrap_or_default();
        if id.is_none() && method == "exit" {
            return Ok(false);
        }
        if id.is_none() && method == "$/cancelRequest" {
            if let Some(id) = request_id(&message["params"]["id"])
                && let Some(flag) = self.tickets.remove(&id).and_then(|weak| weak.upgrade())
            {
                flag.store(true, Ordering::Release);
                self.cancellation_pending.store(true, Ordering::Release);
                let _ = self.events.try_send(Event::Wake);
            }
            return Ok(true);
        }
        if !self.enqueue(message, id.as_ref())?
            && let Some(id) = id
        {
            send(
                output,
                &reply(Some(&id), Err(error(-32_802, "event queue full"))),
            )?;
        }
        Ok(true)
    }

    fn enqueue(&mut self, message: Value, id: Option<&Id>) -> Result<bool, CrabinaryError> {
        let ticket = id.map(|id| (id.clone(), Arc::new(AtomicBool::new(false))));
        let flag = ticket.as_ref().map(|(_, flag)| Arc::downgrade(flag));
        let document_mutation = id.is_none()
            && matches!(
                message["method"].as_str(),
                Some("textDocument/didOpen" | "textDocument/didChange" | "textDocument/didClose")
            );
        let opened = if id.is_none() && message["method"].as_str() == Some("textDocument/didOpen") {
            path(&message["params"]["textDocument"]["uri"]).ok()
        } else {
            None
        };
        let mut overflow = self
            .overflow
            .lock()
            .map_err(|_| CrabinaryError::Cancelled)?;
        let event = Event::Message(message, ticket);
        let result = if overflow.after.is_some() {
            Err(TrySendError::Full(event))
        } else {
            self.events.try_send(event)
        };
        match result {
            Ok(()) => {
                self.admitted += 1;
                if document_mutation {
                    overflow.document_epoch = overflow.document_epoch.wrapping_add(1);
                }
                if let Some(file) = opened {
                    overflow.opened.insert(file, self.admitted);
                }
                overflow.record_epoch(self.admitted);
            }
            Err(TrySendError::Full(event)) => {
                if let Event::Message(message, None) = event {
                    if document_mutation {
                        overflow.document_epoch = overflow.document_epoch.wrapping_add(1);
                    }
                    overflow.discard(&message, opened, self.admitted);
                }
                return Ok(false);
            }
            Err(TrySendError::Disconnected(_)) => return Err(CrabinaryError::Cancelled),
        }
        drop(overflow);
        if let Some((id, flag)) = id.zip(flag) {
            if self.tickets.len() >= MAX_PENDING + EVENT_BACKLOG {
                self.tickets.retain(|_, ticket| ticket.strong_count() > 0);
            }
            self.tickets.insert(id.clone(), flag);
        }
        Ok(true)
    }

    fn read(mut self, mut output: impl Write) {
        let mut input = io::stdin().lock();
        while let Some(message) = read_message(&mut input) {
            match self.admit(&message, &mut output) {
                Ok(true) => {}
                Ok(false) => {
                    let _ = self.events.send(Event::Exit);
                    return;
                }
                Err(_) => break,
            }
        }
        let _ = self.events.send(Event::Closed);
    }
}

struct FrameWriter {
    frames: SyncSender<Option<Vec<u8>>>,
    frame: Vec<u8>,
}

impl Write for FrameWriter {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.frame.extend_from_slice(bytes);
        Ok(bytes.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.frames
            .send(Some(std::mem::take(&mut self.frame)))
            .map_err(|_| io::ErrorKind::BrokenPipe.into())
    }
}

fn write_frames(frames: &Receiver<Option<Vec<u8>>>) -> Result<(), CrabinaryError> {
    let mut output = io::stdout().lock();
    while let Ok(Some(frame)) = frames.recv() {
        output
            .write_all(&frame)
            .and_then(|()| output.flush())
            .map_err(|err| CrabinaryError::io("write LSP response", err))?;
    }
    Ok(())
}

pub(super) fn run() -> Result<(), CrabinaryError> {
    let (events, receiver) = sync_channel(EVENT_BACKLOG);
    let (frames, output) = sync_channel(EVENT_BACKLOG);
    let writer = std::thread::spawn(move || write_frames(&output));
    let stream = || FrameWriter {
        frames: frames.clone(),
        frame: Vec::new(),
    };
    let mut session = SessionSupervisor::new(stream(), events.clone());
    let ingress = Ingress::new(events, &session);
    let errors = stream();
    std::thread::spawn(move || ingress.read(errors));
    let result = run_loop(&mut session, &receiver);
    let _ = frames.send(None);
    writer
        .join()
        .map_err(|_| error(-32_603, "LSP writer failed"))??;
    match result {
        Ok(()) => Ok(()),
        Err(err) if exit_before_shutdown(&err) => std::process::exit(1),
        Err(err) => Err(err),
    }
}

pub(super) fn run_loop<W: Write>(
    session: &mut SessionSupervisor<W>,
    receiver: &Receiver<Event>,
) -> Result<(), CrabinaryError> {
    loop {
        let event = receiver.recv_timeout(Duration::from_millis(100));
        session.checkpoint()?;
        match event {
            Ok(Event::Message(message, cancelled)) => {
                session.received += 1;
                if !session.handle(&message, cancelled)? {
                    break;
                }
            }
            Ok(Event::Exit) if session.shutdown => break,
            Ok(Event::Exit) => return Err(error(-32_600, EXIT_BEFORE_SHUTDOWN)),
            Ok(Event::Wake) => {}
            #[cfg(test)]
            Ok(Event::Input(bytes)) => {
                if !session.receive(&bytes)? {
                    break;
                }
            }
            Ok(Event::Finished {
                role,
                generation,
                seq,
                result,
            }) => session.finished(role, generation, seq, result)?,
            Ok(Event::Closed) | Err(RecvTimeoutError::Disconnected) => break,
            Err(RecvTimeoutError::Timeout) => {}
        }
        session.checkpoint()?;
        session.resynchronize()?;
        session.expire()?;
        session.schedule()?;
    }
    Ok(())
}

#[cfg(test)]
mod tests {
    use std::io::Cursor;

    use super::*;

    fn open(file: &str) -> Value {
        json!({
            "jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri(file),"version":1,"text":"fn f() {}"}}
        })
    }

    fn next(output: &mut Cursor<Vec<u8>>) -> Value {
        sonic_rs::from_slice(&read_message(output).unwrap()).unwrap()
    }

    #[test]
    fn overflow_recovers_only_lost_documents_at_their_latest_versions() {
        let (events, receiver) = sync_channel(EVENT_BACKLOG);
        let mut session = SessionSupervisor::scripted(Vec::new(), events.clone());
        session.settings = Some(Arc::new(
            Settings::negotiate(&json!({"capabilities":{"textDocument":{"diagnostic":{}}}}))
                .unwrap(),
        ));
        let a = "/virtual/untouched.rs";
        let b = "/virtual/lost-open.rs";
        let c = "/virtual/lost-change.rs";
        for file in [a, c] {
            session
                .receive(&sonic_rs::to_vec(&open(file)).unwrap())
                .unwrap();
        }
        let mut ingress = Ingress::new(events.clone(), &session);
        for _ in 0..EVENT_BACKLOG {
            ingress
                .admit(br#"{"jsonrpc":"2.0","method":"noop"}"#, &mut session.output)
                .unwrap();
        }
        let change = |file: &str, version: i32, text: &str| {
            json!({"jsonrpc":"2.0","method":"textDocument/didChange",
                   "params":{"textDocument":{"uri":uri(file),"version":version},
                             "contentChanges":[{"text":text}]}})
        };
        for frame in [open(b), change(b, 3, "lost"), change(c, 4, "lost")] {
            ingress
                .admit(&sonic_rs::to_vec(&frame).unwrap(), &mut session.output)
                .unwrap();
        }
        let end = std::thread::spawn(move || events.send(Event::Closed).unwrap());
        run_loop(&mut session, &receiver).unwrap();
        end.join().unwrap();

        let symbols = |file: &str, id: i64| {
            json!({"jsonrpc":"2.0","id":id,"method":"textDocument/documentSymbol",
                   "params":{"textDocument":{"uri":uri(file)}}})
        };
        for frame in [
            symbols(a, 1),
            change(b, 2, "older"),
            change(c, 3, "older"),
            symbols(b, 2),
            symbols(c, 3),
            change(b, 4, "fn recovered_b() {}"),
            change(c, 5, "fn recovered_c() {}"),
            symbols(b, 4),
            symbols(c, 5),
        ] {
            ingress
                .admit(&sonic_rs::to_vec(&frame).unwrap(), &mut session.output)
                .unwrap();
        }
        session.events.send(Event::Closed).unwrap();
        run_loop(&mut session, &receiver).unwrap();
        for (id, file, text) in [
            (1, a, "fn f() {}"),
            (4, b, "fn recovered_b() {}"),
            (5, c, "fn recovered_c() {}"),
        ] {
            let (role, generation, job) = session.submitted.pop_front().unwrap();
            assert_eq!(job.id, Id::Number(id));
            assert_eq!(job.path, file);
            assert_eq!(job.document().unwrap().overlay.text(), text);
            session
                .finished(role, generation, job.seq, Ok(Answer::Json(json!([]))))
                .unwrap();
            session.schedule().unwrap();
        }
        let mut output = Cursor::new(session.output);
        let mut replies = Vec::new();
        while let Some(bytes) = read_message(&mut output) {
            let frame: Value = sonic_rs::from_slice(&bytes).unwrap();
            if let Some(id) = frame["id"].as_i64() {
                replies.push((id, frame["error"]["code"].as_i64()));
            }
        }
        replies.sort_unstable();
        assert_eq!(
            replies,
            [
                (1, None),
                (2, Some(-32_801)),
                (3, Some(-32_801)),
                (4, None),
                (5, None)
            ]
        );
    }

    #[test]
    fn failed_push_refresh_withdraws_prior_errors_and_warns_after_the_last_attempt() {
        for crash in [true, false] {
            let (events, _) = sync_channel(EVENT_BACKLOG);
            let mut session = SessionSupervisor::scripted(Vec::new(), events);
            let root = uri(concat!(env!("CARGO_MANIFEST_DIR"), "/src/syntax"));
            session.settings = Some(Arc::new(
                Settings::negotiate(&json!({"rootUri":root})).unwrap(),
            ));
            let file = "/virtual/broken.rs";
            let mut initial = open(file);
            initial["params"]["textDocument"]["text"] = json!("fn broken(");
            session
                .receive(&sonic_rs::to_vec(&initial).unwrap())
                .unwrap();
            session.schedule().unwrap();
            let (role, generation, job) = session.submitted.pop_front().unwrap();
            session
                .finished(
                    role,
                    generation,
                    job.seq,
                    Ok(Answer::Json(json!([{"message":"unclosed delimiter"}]))),
                )
                .unwrap();
            let mut output = Cursor::new(std::mem::take(&mut session.output));
            let first = next(&mut output);
            assert_eq!(first["params"]["version"].as_i64(), Some(1));
            assert_eq!(first["params"]["diagnostics"].as_array().unwrap().len(), 1);

            let corrected = json!({"jsonrpc":"2.0","method":"textDocument/didChange",
                "params":{"textDocument":{"uri":uri(file),"version":2},
                          "contentChanges":[{"text":"fn fixed() {}"}]}});
            session
                .receive(&sonic_rs::to_vec(&corrected).unwrap())
                .unwrap();
            for _ in 0..=usize::from(crash) {
                session.schedule().unwrap();
                assert_eq!(session.output.as_slice(), b"");
                let (role, generation, job) = session.submitted.pop_front().unwrap();
                assert_eq!(job.document().unwrap().overlay.text(), "fn fixed() {}");
                let failure = if crash {
                    CrabinaryError::Cancelled
                } else {
                    error(-32_803, "analysis unavailable")
                };
                session
                    .finished(role, generation, job.seq, Err(failure))
                    .unwrap();
            }
            let mut output = Cursor::new(session.output);
            let cleared = next(&mut output);
            assert_eq!(
                cleared["method"].as_str(),
                Some("textDocument/publishDiagnostics")
            );
            assert_eq!(cleared["params"]["uri"].as_str(), Some(uri(file).as_str()));
            assert_eq!(cleared["params"]["version"].as_i64(), Some(2));
            assert_eq!(cleared["params"]["diagnostics"], json!([]));
            let warning = next(&mut output);
            assert_eq!(warning["method"].as_str(), Some("window/logMessage"));
            assert_eq!(warning["params"]["type"].as_i64(), Some(2));
            assert!(read_message(&mut output).is_none());
        }
    }

    #[test]
    fn lost_reopen_starts_a_new_generation_and_resets_the_version_floor() {
        let (events, receiver) = sync_channel(1);
        let mut session = SessionSupervisor::scripted(Vec::new(), events.clone());
        session.settings = Some(Arc::new(
            Settings::negotiate(&json!({"capabilities":{"textDocument":{"diagnostic":{}}}}))
                .unwrap(),
        ));
        let file = "/virtual/reopened.rs";
        let mut ingress = Ingress::new(events.clone(), &session);
        let mut first = open(file);
        first["params"]["textDocument"]["version"] = json!(88);
        for frame in [
            first,
            json!({"jsonrpc":"2.0","method":"textDocument/didClose",
                   "params":{"textDocument":{"uri":uri(file)}}}),
            open(file),
        ] {
            ingress
                .admit(&sonic_rs::to_vec(&frame).unwrap(), &mut session.output)
                .unwrap();
        }
        let end = std::thread::spawn(move || events.send(Event::Closed).unwrap());
        run_loop(&mut session, &receiver).unwrap();
        end.join().unwrap();
        let recovered = json!({"jsonrpc":"2.0","method":"textDocument/didChange",
            "params":{"textDocument":{"uri":uri(file),"version":2},
                      "contentChanges":[{"text":"fn reopened() {}"}]}});
        session
            .receive(&sonic_rs::to_vec(&recovered).unwrap())
            .unwrap();
        let doc = &session.docs.open[file];
        assert!(doc.synced);
        assert!(doc.overlay.document_generation() > 1);
        assert_eq!(doc.overlay.version(), 2);
        assert_eq!(doc.overlay.text(), "fn reopened() {}");
    }

    #[test]
    fn overflow_closes_queued_opens_before_resync_and_reopen() {
        let (events, receiver) = sync_channel(EVENT_BACKLOG);
        let mut session = SessionSupervisor::scripted(Vec::new(), events.clone());
        session.settings = Some(Arc::new(
            Settings::negotiate(&json!({"capabilities":{"textDocument":{"diagnostic":{}}}}))
                .unwrap(),
        ));
        let mut ingress = Ingress::new(events.clone(), &session);
        let a = "/virtual/a.rs";
        let b = "/virtual/b.rs";
        let c = "/virtual/c.rs";
        for file in [a, b, c] {
            ingress
                .admit(&sonic_rs::to_vec(&open(file)).unwrap(), &mut session.output)
                .unwrap();
        }
        for _ in 3..EVENT_BACKLOG {
            ingress
                .admit(br#"{"jsonrpc":"2.0","method":"noop"}"#, &mut session.output)
                .unwrap();
        }
        for file in [a, c, a] {
            let close = json!({
                "jsonrpc":"2.0","method":"textDocument/didClose",
                "params":{"textDocument":{"uri":uri(file)}}
            });
            ingress
                .admit(&sonic_rs::to_vec(&close).unwrap(), &mut session.output)
                .unwrap();
        }
        let end = std::thread::spawn(move || events.send(Event::Closed).unwrap());
        run_loop(&mut session, &receiver).unwrap();
        end.join().unwrap();
        for frame in [
            json!({
                "jsonrpc":"2.0","method":"textDocument/didChange",
                "params":{"textDocument":{"uri":uri(b),"version":2},
                          "contentChanges":[{"text":"fn g() {}"}]}
            }),
            json!({
                "jsonrpc":"2.0","id":1,"method":"textDocument/hover",
                "params":{"textDocument":{"uri":uri(b)},"position":{"line":0,"character":3}}
            }),
            open(a),
        ] {
            ingress
                .admit(&sonic_rs::to_vec(&frame).unwrap(), &mut session.output)
                .unwrap();
        }
        session.events.send(Event::Closed).unwrap();
        run_loop(&mut session, &receiver).unwrap();
        let snapshot = &session.submitted.front().unwrap().2.snapshot;
        assert_eq!(snapshot.len(), 1);
        assert!(snapshot[b].synced);
        assert_eq!(snapshot[b].overlay.text(), "fn g() {}");
        assert!(session.docs.open[a].synced);
        assert!(!session.docs.open.contains_key(c));
    }

    const LIB: &str = concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs");

    fn spill_session() -> (SessionSupervisor<Vec<u8>>, Ingress, Receiver<Event>) {
        let (events, receiver) = sync_channel(EVENT_BACKLOG);
        let mut session = SessionSupervisor::scripted(Vec::new(), events.clone());
        session.settings = Some(Arc::new(
            Settings::negotiate(&json!({
                "rootUri": uri(env!("CARGO_MANIFEST_DIR")),
                "capabilities": {
                    "textDocument": {"diagnostic": {}},
                    "workspace": {"workspaceEdit": {"documentChanges": true}}
                }
            }))
            .unwrap(),
        ));
        session
            .receive(&sonic_rs::to_vec(&open(LIB)).unwrap())
            .unwrap();
        let mut ingress = Ingress::new(events, &session);
        for _ in 0..EVENT_BACKLOG {
            ingress
                .admit(br#"{"jsonrpc":"2.0","method":"noop"}"#, &mut session.output)
                .unwrap();
        }
        (session, ingress, receiver)
    }

    fn spill(ingress: &mut Ingress, frame: &Value) {
        ingress
            .admit(&sonic_rs::to_vec(frame).unwrap(), &mut io::sink())
            .unwrap();
    }

    fn drain_spill(session: &mut SessionSupervisor<Vec<u8>>, receiver: &Receiver<Event>) {
        let events = session.events.clone();
        let end = std::thread::spawn(move || events.send(Event::Closed).unwrap());
        run_loop(session, receiver).unwrap();
        end.join().unwrap();
    }

    fn did_close(file: &str) -> Value {
        json!({"jsonrpc":"2.0","method":"textDocument/didClose",
               "params":{"textDocument":{"uri":uri(file)}}})
    }

    fn did_save(file: &str) -> Value {
        json!({"jsonrpc":"2.0","method":"textDocument/didSave",
               "params":{"textDocument":{"uri":uri(file)}}})
    }

    fn diagnostic_request(file: &str, id: i64) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/diagnostic",
               "params":{"textDocument":{"uri":uri(file)}}})
    }

    fn frames(bytes: &[u8]) -> Vec<Value> {
        let mut cursor = Cursor::new(bytes);
        let mut collected = Vec::new();
        while let Some(frame) = read_message(&mut cursor) {
            collected.push(sonic_rs::from_slice(&frame).unwrap());
        }
        collected
    }

    fn detects_drop_message(frame: &Value) -> bool {
        if frame["method"].as_str() != Some("window/logMessage") {
            return false;
        }
        let Some(message) = frame["params"]["message"].as_str() else {
            return false;
        };
        let message = message.to_ascii_lowercase();
        (message.contains("save") || message.contains("saving"))
            && (message.contains("drop") || message.contains("overload"))
    }

    fn take_reply(session: &mut SessionSupervisor<Vec<u8>>, id: i64) -> Value {
        let output = std::mem::take(&mut session.output);
        for frame in frames(&output) {
            if frame["id"].as_i64() == Some(id) {
                return frame;
            }
        }
        panic!("missing reply for {id}");
    }

    fn finish_next(session: &mut SessionSupervisor<Vec<u8>>, file: &str, answer: Answer) {
        let (role, generation, job) = session.submitted.pop_front().unwrap();
        assert_eq!(job.path.as_str(), file);
        session
            .finished(role, generation, job.seq, Ok(answer))
            .unwrap();
    }

    fn check_session(
        tag: &str,
        sources: &[(&str, &str)],
    ) -> (
        SessionSupervisor<Vec<u8>>,
        Ingress,
        Receiver<Event>,
        Vec<String>,
    ) {
        let root = (0..1000_u32)
            .map(|attempt| {
                std::env::temp_dir().join(format!(
                    "crabinary-savegen-{}-{tag}-{attempt}",
                    std::process::id()
                ))
            })
            .find(|candidate| std::fs::create_dir(candidate).is_ok())
            .expect("no fresh savegen directory");
        let root = root.canonicalize().unwrap();
        std::fs::create_dir(root.join("src")).unwrap();
        std::fs::write(
            root.join("Cargo.toml"),
            "[package]\nname='savegen'\nversion='0.1.0'\nedition='2024'\n\n[workspace]\n",
        )
        .unwrap();
        std::fs::write(
            root.join("Cargo.lock"),
            "version = 4\n\n[[package]]\nname='savegen'\nversion='0.1.0'\n",
        )
        .unwrap();
        std::fs::write(root.join("src/lib.rs"), "pub fn fixture() {}\n").unwrap();
        let mut files = Vec::new();
        for (name, text) in sources {
            let file = root.join(name);
            std::fs::write(&file, text).unwrap();
            files.push(file.to_str().unwrap().to_owned());
        }
        let (events, receiver) = sync_channel(EVENT_BACKLOG);
        let mut session = SessionSupervisor::scripted(Vec::new(), events.clone());
        session.settings = Some(Arc::new(
            Settings::negotiate(&json!({
                "rootUri": uri(root.to_str().unwrap()),
                "initializationOptions": {"trusted": true, "checkOnSave": true},
                "capabilities": {
                    "textDocument": {"diagnostic": {}},
                    "workspace": {"workspaceEdit": {"documentChanges": true}}
                }
            }))
            .unwrap(),
        ));
        for (file, (_, text)) in files.iter().zip(sources.iter()) {
            let frame = json!({"jsonrpc":"2.0","method":"textDocument/didOpen",
                "params":{"textDocument":{"uri":uri(file),"version":1,"text":text}}});
            session.receive(&sonic_rs::to_vec(&frame).unwrap()).unwrap();
        }
        let ingress = Ingress::new(events, &session);
        (session, ingress, receiver, files)
    }

    fn request_rename(session: &mut SessionSupervisor<Vec<u8>>, id: i64) {
        session
            .receive(&sonic_rs::to_vec(&rename_request(LIB, id)).unwrap())
            .unwrap();
    }

    fn assert_stale_edit(session: &mut SessionSupervisor<Vec<u8>>, id: i64) {
        let mut output = Cursor::new(std::mem::take(&mut session.output));
        while let Some(bytes) = read_message(&mut output) {
            let frame: Value = sonic_rs::from_slice(&bytes).unwrap();
            if frame["id"].as_i64() == Some(id) {
                assert_eq!(frame["error"]["code"].as_i64(), Some(-32_801));
                return;
            }
        }
        panic!("missing stale response for {id}");
    }

    fn flight_session(tag: &str) -> (SessionSupervisor<Vec<u8>>, Ingress, Receiver<Event>, String) {
        let root = (0..1000_u32)
            .map(|attempt| {
                std::env::temp_dir().join(format!(
                    "crabinary-flight-{}-{tag}-{attempt}",
                    std::process::id()
                ))
            })
            .find(|candidate| std::fs::create_dir(candidate).is_ok())
            .expect("no fresh flight directory");
        let root = root.canonicalize().unwrap();
        let file = root.join("lib.rs");
        std::fs::write(&file, "fn f() {}").unwrap();
        let file = file.to_str().unwrap().to_owned();
        let (events, receiver) = sync_channel(EVENT_BACKLOG);
        let mut session = SessionSupervisor::scripted(Vec::new(), events.clone());
        session.settings = Some(Arc::new(
            Settings::negotiate(&json!({
                "rootUri": uri(root.to_str().unwrap()),
                "capabilities": {
                    "textDocument": {"diagnostic": {}},
                    "workspace": {"workspaceEdit": {"documentChanges": true}}
                }
            }))
            .unwrap(),
        ));
        session
            .receive(&sonic_rs::to_vec(&open(&file)).unwrap())
            .unwrap();
        let ingress = Ingress::new(events, &session);
        (session, ingress, receiver, file)
    }

    fn spilled_flight_session(
        tag: &str,
    ) -> (SessionSupervisor<Vec<u8>>, Ingress, Receiver<Event>, String) {
        let (session, mut ingress, receiver, file) = flight_session(tag);
        for _ in 0..EVENT_BACKLOG {
            ingress
                .admit(br#"{"jsonrpc":"2.0","method":"noop"}"#, &mut io::sink())
                .unwrap();
        }
        (session, ingress, receiver, file)
    }

    fn rename_request(file: &str, id: i64) -> Value {
        json!({"jsonrpc":"2.0","id":id,"method":"textDocument/rename",
            "params":{"textDocument":{"uri":uri(file)},"position":{"line":0,"character":3},"newName":"sum"}})
    }

    fn did_change(file: &str, version: i32, text: &str) -> Value {
        json!({"jsonrpc":"2.0","method":"textDocument/didChange",
               "params":{"textDocument":{"uri":uri(file),"version":version},
                         "contentChanges":[{"text":text}]}})
    }

    fn valid_rename_answer(job: &Job) -> Answer {
        let hash = job.document().unwrap().overlay.overlay_hash();
        Answer::Rename(
            Ok(crate::adapter::RenamePayload {
                edits: vec![crate::adapter::WorkspaceTextEdit {
                    file: job.path.clone(),
                    expected_file_hash: Some(hash),
                    byte_start: 3,
                    byte_end: 4,
                    new_text: "sum".into(),
                }],
                refusal_reason: None,
            }),
            crate::lsp::responses::CompilerInputs::default(),
        )
    }

    fn finish_rename(session: &mut SessionSupervisor<Vec<u8>>) {
        let (role, generation, job) = session.submitted.pop_front().unwrap();
        let answer = valid_rename_answer(&job);
        session
            .finished(role, generation, job.seq, Ok(answer))
            .unwrap();
    }

    fn assert_reply_ok(session: &mut SessionSupervisor<Vec<u8>>, id: i64) {
        let mut output = Cursor::new(std::mem::take(&mut session.output));
        while let Some(bytes) = read_message(&mut output) {
            let frame: Value = sonic_rs::from_slice(&bytes).unwrap();
            if frame["id"].as_i64() == Some(id) {
                assert!(frame.get("error").is_none());
                assert!(frame["result"]["documentChanges"].as_array().is_some());
                return;
            }
        }
        panic!("missing reply for {id}");
    }

    fn remove_flight_root(file: &str) {
        let _ = std::fs::remove_file(file);
        let _ = std::fs::remove_dir(Path::new(file).parent().unwrap());
    }

    fn remove_check_root(file: &str) {
        let _ = std::fs::remove_dir_all(Path::new(file).parent().unwrap());
    }

    #[test]
    fn queued_document_mutation_after_rename_enqueue_stales_its_commit() {
        for (tag, mutated) in [("control", false), ("queued", true)] {
            let (mut session, mut ingress, _receiver, file) = flight_session(tag);
            session
                .receive(&sonic_rs::to_vec(&rename_request(&file, 41)).unwrap())
                .unwrap();
            session.schedule().unwrap();
            if mutated {
                ingress
                    .admit(
                        &sonic_rs::to_vec(&did_change(&file, 2, "fn g() {}")).unwrap(),
                        &mut io::sink(),
                    )
                    .unwrap();
            }
            finish_rename(&mut session);
            if mutated {
                assert_stale_edit(&mut session, 41);
            } else {
                assert_reply_ok(&mut session, 41);
            }
            remove_flight_root(&file);
        }
    }

    #[test]
    fn queued_mutation_admitted_before_request_processing_stales_its_commit() {
        for (tag, mutated) in [("prequeued-control", false), ("prequeued-change", true)] {
            let (mut session, mut ingress, receiver, file) = flight_session(tag);
            ingress
                .admit(
                    &sonic_rs::to_vec(&rename_request(&file, 41)).unwrap(),
                    &mut io::sink(),
                )
                .unwrap();
            if mutated {
                ingress
                    .admit(
                        &sonic_rs::to_vec(&did_change(&file, 2, "fn g() {}")).unwrap(),
                        &mut io::sink(),
                    )
                    .unwrap();
            }
            let Event::Message(message, ticket) = receiver.try_recv().unwrap() else {
                unreachable!()
            };
            session.received += 1;
            session.handle(&message, ticket).unwrap();
            session.schedule().unwrap();
            finish_rename(&mut session);
            if mutated {
                assert_stale_edit(&mut session, 41);
            } else {
                assert_reply_ok(&mut session, 41);
            }
            remove_flight_root(&file);
        }
    }

    #[test]
    fn dropped_document_updates_after_rename_enqueue_stale_its_commit() {
        {
            let (mut session, mut ingress, _receiver, file) =
                spilled_flight_session("dropped-pair");
            session
                .receive(&sonic_rs::to_vec(&rename_request(&file, 41)).unwrap())
                .unwrap();
            session.schedule().unwrap();
            let temp = format!("{file}.temp");
            spill(&mut ingress, &open(&temp));
            spill(&mut ingress, &did_close(&temp));
            finish_rename(&mut session);
            assert_stale_edit(&mut session, 41);
            remove_flight_root(&file);
        }
        {
            let (mut session, mut ingress, _receiver, file) =
                spilled_flight_session("dropped-reopen");
            session
                .receive(&sonic_rs::to_vec(&rename_request(&file, 41)).unwrap())
                .unwrap();
            session.schedule().unwrap();
            spill(&mut ingress, &did_close(&file));
            let mut reopen = open(&file);
            reopen["params"]["textDocument"]["text"] = json!("fn g() {}");
            spill(&mut ingress, &reopen);
            finish_rename(&mut session);
            assert_stale_edit(&mut session, 41);
            remove_flight_root(&file);
        }
    }

    #[test]
    fn untracked_open_identity_blocks_references_and_prepare() {
        for method in ["references", "prepareRename"] {
            let (mut session, mut ingress, receiver) = spill_session();
            for i in 0..EVENT_BACKLOG {
                spill(&mut ingress, &open(&format!("{LIB}.{i}")));
            }
            let helper = format!("{LIB}.helper");
            spill(&mut ingress, &open(&helper));
            for i in 0..EVENT_BACKLOG {
                spill(&mut ingress, &did_close(&format!("{LIB}.{i}")));
            }
            drain_spill(&mut session, &receiver);
            assert!(session.open_identity_unknown().unwrap());
            let request = |id: i64| {
                json!({"jsonrpc":"2.0","id":id,"method":format!("textDocument/{method}"),
                    "params":{"textDocument":{"uri":uri(LIB)},"position":{"line":0,"character":3},
                              "context":{"includeDeclaration":true}}})
            };
            session
                .receive(&sonic_rs::to_vec(&request(51)).unwrap())
                .unwrap();
            assert_stale_edit(&mut session, 51);
            assert!(session.queue.is_empty());
            spill(&mut ingress, &did_close(&helper));
            drain_spill(&mut session, &receiver);
            session
                .receive(&sonic_rs::to_vec(&request(52)).unwrap())
                .unwrap();
            assert_eq!(
                session.queue.front().map(|job| &job.id),
                Some(&Id::Number(52))
            );
        }
    }

    #[test]
    fn queued_document_mutation_after_reference_enqueue_stales_its_commit() {
        for (tag, method) in [("references", "references"), ("prepare", "prepareRename")] {
            let (mut session, mut ingress, _receiver, file) = flight_session(tag);
            let request = json!({"jsonrpc":"2.0","id":61,"method":format!("textDocument/{method}"),
                "params":{"textDocument":{"uri":uri(&file)},"position":{"line":0,"character":3},
                          "context":{"includeDeclaration":true}}});
            session
                .receive(&sonic_rs::to_vec(&request).unwrap())
                .unwrap();
            session.schedule().unwrap();
            ingress
                .admit(
                    &sonic_rs::to_vec(&did_change(&file, 2, "fn g() {}")).unwrap(),
                    &mut io::sink(),
                )
                .unwrap();
            let (role, generation, job) = session.submitted.pop_front().unwrap();
            session
                .finished(role, generation, job.seq, Ok(Answer::Json(json!([]))))
                .unwrap();
            assert_stale_edit(&mut session, 61);
            remove_flight_root(&file);
        }
    }

    #[test]
    fn rejected_change_withdraws_published_push_diagnostics() {
        let (events, _receiver) = sync_channel(EVENT_BACKLOG);
        let mut session = SessionSupervisor::scripted(Vec::new(), events);
        let root = uri(concat!(env!("CARGO_MANIFEST_DIR"), "/src/syntax"));
        session.settings = Some(Arc::new(
            Settings::negotiate(&json!({"rootUri":root})).unwrap(),
        ));
        let file = "/virtual/broken.rs";
        let mut initial = open(file);
        initial["params"]["textDocument"]["text"] = json!("let s = \"\u{1f600}\"; fn broken(");
        session
            .receive(&sonic_rs::to_vec(&initial).unwrap())
            .unwrap();
        session.schedule().unwrap();
        let (role, generation, job) = session.submitted.pop_front().unwrap();
        session
            .finished(
                role,
                generation,
                job.seq,
                Ok(Answer::Json(json!([{"message":"unclosed delimiter"}]))),
            )
            .unwrap();
        let mut output = Cursor::new(std::mem::take(&mut session.output));
        let first = next(&mut output);
        assert_eq!(first["params"]["version"].as_i64(), Some(1));
        assert_eq!(first["params"]["diagnostics"].as_array().unwrap().len(), 1);
        let splitting = json!({"jsonrpc":"2.0","method":"textDocument/didChange",
            "params":{"textDocument":{"uri":uri(file),"version":2},
                      "contentChanges":[{"range":{"start":{"line":0,"character":10},"end":{"line":0,"character":11}},"text":"x"}]}});
        session
            .receive(&sonic_rs::to_vec(&splitting).unwrap())
            .unwrap();
        assert!(!session.docs.open[file].synced);
        let mut output = Cursor::new(std::mem::take(&mut session.output));
        let mut frames = Vec::new();
        while let Some(bytes) = read_message(&mut output) {
            frames.push(sonic_rs::from_slice::<Value>(&bytes).unwrap());
        }
        assert!(
            frames.iter().any(|frame| {
                frame["method"].as_str() == Some("textDocument/publishDiagnostics")
                    && frame["params"]["uri"].as_str() == Some(uri(file).as_str())
                    && frame["params"]["diagnostics"] == json!([])
            }),
            "empty publishDiagnostics missing after rejected change"
        );
        let corrected = did_change(file, 3, "fn fixed() {}");
        session
            .receive(&sonic_rs::to_vec(&corrected).unwrap())
            .unwrap();
        assert!(session.docs.open[file].synced);
        session.schedule().unwrap();
        let (role, generation, job) = session.submitted.pop_front().unwrap();
        session
            .finished(
                role,
                generation,
                job.seq,
                Ok(Answer::Json(json!([{"message":"still broken"}]))),
            )
            .unwrap();
        let mut output = Cursor::new(session.output);
        let republished = next(&mut output);
        assert_eq!(republished["params"]["version"].as_i64(), Some(3));
        assert_eq!(
            republished["params"]["diagnostics"]
                .as_array()
                .unwrap()
                .len(),
            1
        );
    }

    #[test]
    fn invalid_did_open_withdraws_push_diagnostics_once() {
        let (events, _receiver) = sync_channel(EVENT_BACKLOG);
        let mut session = SessionSupervisor::scripted(Vec::new(), events);
        let root = uri(concat!(env!("CARGO_MANIFEST_DIR"), "/src/syntax"));
        session.settings = Some(Arc::new(
            Settings::negotiate(&json!({"rootUri":root})).unwrap(),
        ));
        let file = "/virtual/broken.rs";
        let mut initial = open(file);
        initial["params"]["textDocument"]["text"] = json!("let s = \"\u{1f600}\"; fn broken(");
        session
            .receive(&sonic_rs::to_vec(&initial).unwrap())
            .unwrap();
        session.schedule().unwrap();
        let (role, generation, job) = session.submitted.pop_front().unwrap();
        session
            .finished(
                role,
                generation,
                job.seq,
                Ok(Answer::Json(json!([{"message":"unclosed delimiter"}]))),
            )
            .unwrap();
        let mut output = Cursor::new(std::mem::take(&mut session.output));
        let first = next(&mut output);
        assert_eq!(first["params"]["version"].as_i64(), Some(1));
        assert_eq!(first["params"]["diagnostics"].as_array().unwrap().len(), 1);
        let splitting = json!({"jsonrpc":"2.0","method":"textDocument/didChange",
            "params":{"textDocument":{"uri":uri(file),"version":2},
                      "contentChanges":[{"range":{"start":{"line":0,"character":10},"end":{"line":0,"character":11}},"text":"x"}]}});
        session
            .receive(&sonic_rs::to_vec(&splitting).unwrap())
            .unwrap();
        assert!(!session.docs.open[file].synced);
        drop(std::mem::take(&mut session.output));
        let invalid_open = json!({"jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri(file),"version":3}}});
        session
            .receive(&sonic_rs::to_vec(&invalid_open).unwrap())
            .unwrap();
        let mut output = Cursor::new(std::mem::take(&mut session.output));
        let mut frames = Vec::new();
        while let Some(bytes) = read_message(&mut output) {
            frames.push(sonic_rs::from_slice::<Value>(&bytes).unwrap());
        }
        assert_eq!(
            frames
                .iter()
                .filter(|frame| {
                    frame["method"].as_str() == Some("textDocument/publishDiagnostics")
                        && frame["params"]["uri"].as_str() == Some(uri(file).as_str())
                        && frame["params"]["diagnostics"] == json!([])
                })
                .count(),
            1
        );
        session
            .receive(&sonic_rs::to_vec(&open(file)).unwrap())
            .unwrap();
        assert!(session.docs.open[file].synced);
    }

    #[test]
    fn collapsed_open_close_pairs_release_spill_capacity_for_later_opens() {
        let (mut session, mut ingress, receiver) = spill_session();
        for i in 0..EVENT_BACKLOG {
            let file = format!("{LIB}.{i}");
            spill(&mut ingress, &open(&file));
            spill(&mut ingress, &did_close(&file));
        }
        let helper = format!("{LIB}.helper");
        spill(&mut ingress, &open(&helper));
        drain_spill(&mut session, &receiver);
        assert!(!session.docs.open[&helper].synced);
        assert_eq!(session.docs.open.len(), 2);
        request_rename(&mut session, 41);
        assert_stale_edit(&mut session, 41);
    }

    #[test]
    fn unknown_open_identity_blocks_edits_until_its_close_is_accounted() {
        let (mut session, mut ingress, receiver) = spill_session();
        for i in 0..=EVENT_BACKLOG {
            spill(&mut ingress, &open(&format!("{LIB}.{i}")));
        }
        for i in 0..EVENT_BACKLOG {
            spill(&mut ingress, &did_close(&format!("{LIB}.{i}")));
        }
        drain_spill(&mut session, &receiver);
        for (id, file) in [(41, format!("{LIB}.0")), (42, format!("{LIB}.never"))] {
            spill(&mut ingress, &did_close(&file));
            drain_spill(&mut session, &receiver);
            request_rename(&mut session, id);
            assert_stale_edit(&mut session, id);
        }
        spill(&mut ingress, &did_close(&format!("{LIB}.{EVENT_BACKLOG}")));
        drain_spill(&mut session, &receiver);
        request_rename(&mut session, 43);
        assert_eq!(
            session.queue.front().map(|job| &job.id),
            Some(&Id::Number(43))
        );
    }

    #[test]
    fn queued_close_does_not_release_another_documents_spill_slot() {
        let (events, receiver) = sync_channel(2);
        let mut session = SessionSupervisor::scripted(Vec::new(), events.clone());
        session.settings = Some(Arc::new(
            Settings::negotiate(&json!({"capabilities":{"textDocument":{"diagnostic":{}}}}))
                .unwrap(),
        ));
        session
            .receive(&sonic_rs::to_vec(&open(LIB)).unwrap())
            .unwrap();
        let mut ingress = Ingress::new(events, &session);
        spill(&mut ingress, &did_close(LIB));
        spill(&mut ingress, &json!({"jsonrpc":"2.0","method":"noop"}));
        spill(&mut ingress, &open(LIB));
        let Event::Message(message, ticket) = receiver.try_recv().unwrap() else {
            unreachable!()
        };
        session.received += 1;
        session.handle(&message, ticket).unwrap();
        session.resynchronize().unwrap();
        spill(&mut ingress, &did_close(LIB));
        for i in 0..=EVENT_BACKLOG {
            spill(&mut ingress, &open(&format!("{LIB}.{i}")));
        }
        drain_spill(&mut session, &receiver);
        assert!(!session.docs.open.contains_key(LIB));
        assert_eq!(session.docs.open.len(), EVENT_BACKLOG);
        assert!(session.docs.open.values().all(|doc| !doc.synced));
        assert!(session.open_identity_unknown().unwrap());
    }

    #[test]
    fn overflow_close_of_preopened_document_is_not_released_as_spill_pair() {
        let (mut session, mut ingress, receiver) = spill_session();
        for frame in [did_close(LIB), open(LIB), did_close(LIB)] {
            spill(&mut ingress, &frame);
        }
        drain_spill(&mut session, &receiver);
        assert!(!session.docs.open.contains_key(LIB));
    }

    #[test]
    fn overflow_open_with_unreadable_version_keeps_unsynced_placeholder() {
        let (mut session, mut ingress, receiver) = spill_session();
        let file = format!("{LIB}.bad");
        spill(
            &mut ingress,
            &json!({"jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri(&file),"text":"fn f() {}"}}}),
        );
        drain_spill(&mut session, &receiver);
        assert!(!session.docs.open[&file].synced);
    }

    #[test]
    fn undrained_spill_loss_blocks_in_flight_rename_commit() {
        let (mut session, mut ingress, _receiver) = spill_session();
        request_rename(&mut session, 41);
        session.schedule().unwrap();
        spill(&mut ingress, &open(&format!("{LIB}.helper")));
        let (role, generation, job) = session.submitted.pop_front().unwrap();
        let payload = crate::adapter::RenamePayload {
            edits: Vec::new(),
            refusal_reason: None,
        };
        let answer = Answer::Rename(
            Ok(payload),
            crate::lsp::responses::CompilerInputs::default(),
        );
        session
            .finished(role, generation, job.seq, Ok(answer))
            .unwrap();
        assert_stale_edit(&mut session, 41);
    }

    #[test]
    fn shutdown_does_not_publish_or_resynchronize_overflowed_notifications() {
        let (events, receiver) = sync_channel(1);
        let mut session = SessionSupervisor::scripted(Vec::new(), events.clone());
        session.settings = Some(Arc::new(Settings::negotiate(&json!({})).unwrap()));
        let file = "/virtual/closing.rs";
        session
            .receive(&sonic_rs::to_vec(&open(file)).unwrap())
            .unwrap();
        let mut ingress = Ingress::new(events.clone(), &session);
        for frame in [
            json!({"jsonrpc":"2.0","id":1,"method":"shutdown"}),
            json!({"jsonrpc":"2.0","method":"textDocument/didClose",
                   "params":{"textDocument":{"uri":uri(file)}}}),
            open(file),
        ] {
            ingress
                .admit(&sonic_rs::to_vec(&frame).unwrap(), &mut session.output)
                .unwrap();
        }
        let end = std::thread::spawn(move || events.send(Event::Exit).unwrap());
        run_loop(&mut session, &receiver).unwrap();
        end.join().unwrap();
        let mut output = Cursor::new(session.output);
        let reply = next(&mut output);
        assert_eq!(reply["id"].as_i64(), Some(1));
        assert!(reply.get("result").is_some_and(JsonValueTrait::is_null));
        assert!(read_message(&mut output).is_none());
    }

    #[test]
    fn failed_diagnostic_publication_is_a_transport_error() {
        let (events, _) = sync_channel(1);
        let mut output = [];
        let mut session = SessionSupervisor::new(&mut output[..], events);
        session.settings = Some(Arc::new(Settings::negotiate(&json!({})).unwrap()));
        let close = br#"{"jsonrpc":"2.0","method":"textDocument/didClose","params":{"textDocument":{"uri":"file:///virtual/closing.rs"}}}"#;
        assert!(matches!(
            session.receive(close),
            Err(CrabinaryError::Io { .. })
        ));
    }

    #[test]
    fn unreadable_open_keeps_unrelated_pending_reply_and_shutdown_live() {
        let (events, _) = sync_channel(EVENT_BACKLOG);
        let mut session = SessionSupervisor::scripted(Vec::new(), events);
        let good = "/virtual/good.rs";
        for frame in [
            json!({"jsonrpc":"2.0","id":1,"method":"initialize",
                   "params":{"capabilities":{"textDocument":{"diagnostic":{}}}}}),
            open(good),
            json!({"jsonrpc":"2.0","id":2,"method":"textDocument/documentSymbol",
                   "params":{"textDocument":{"uri":uri(good)}}}),
            open(concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml/bad.rs")),
        ] {
            session.receive(&sonic_rs::to_vec(&frame).unwrap()).unwrap();
            session.schedule().unwrap();
        }
        let (role, generation, job) = session.submitted.pop_front().unwrap();
        session
            .finished(
                role,
                generation,
                job.seq,
                Ok(Answer::Json(json!([{"name":"f"}]))),
            )
            .unwrap();
        session
            .receive(br#"{"jsonrpc":"2.0","id":3,"method":"shutdown"}"#)
            .unwrap();
        assert!(
            !session
                .receive(br#"{"jsonrpc":"2.0","method":"exit"}"#)
                .unwrap()
        );
        let mut output = Cursor::new(session.output);
        assert_eq!(next(&mut output)["id"].as_i64(), Some(1));
        let rejection = next(&mut output);
        assert_eq!(rejection["method"].as_str(), Some("window/logMessage"));
        assert!(rejection.get("id").is_none());
        let reply = next(&mut output);
        assert_eq!(reply["id"].as_i64(), Some(2));
        assert_eq!(reply["result"][0]["name"].as_str(), Some("f"));
        let shutdown = next(&mut output);
        assert_eq!(shutdown["id"].as_i64(), Some(3));
        assert!(shutdown.get("result").is_some_and(JsonValueTrait::is_null));
        assert!(read_message(&mut output).is_none());
    }

    #[test]
    fn invalid_json_and_out_of_phase_calls_do_not_abort_live_sessions() {
        let (tx, _) = sync_channel(1);
        let mut session = SessionSupervisor::new(Vec::new(), tx);
        for frame in [
            r#"{"broken""#,
            r#"{"jsonrpc":"2.0","id":"a","method":"textDocument/definition"}"#,
            r#"{"jsonrpc":"2.0","id":2,"method":"initialize","params":{"capabilities":{"textDocument":{"diagnostic":{}}}}}"#,
            r#"{"jsonrpc":"2.0","method":"textDocument/didOpen","params":{"textDocument":{"uri":"file:///virtual/source.rs","text":"fn f() {}","version":1}}}"#,
            r#"{"jsonrpc":"2.0","id":"b","method":"textDocument/documentSymbol","params":{"textDocument":{"uri":"file:///virtual/source.rs"}}}"#,
            r#"{"jsonrpc":"2.0","method":"$/cancelRequest","params":{"id":"b"}}"#,
            r#"{"jsonrpc":"2.0","id":"b","method":"shutdown"}"#,
            r#"{"jsonrpc":"2.0","id":4,"method":"initialize"}"#,
        ] {
            let frame = frame.replace(
                "file:///virtual/source.rs",
                &uri(concat!(env!("CARGO_MANIFEST_DIR"), "/src/lib.rs")),
            );
            assert!(session.receive(frame.as_bytes()).unwrap());
        }
        let mut output = Cursor::new(session.output);
        let mut next =
            || sonic_rs::from_slice::<Value>(&read_message(&mut output).unwrap()).unwrap();
        assert_eq!(next()["error"]["code"].as_i64(), Some(-32_700));
        assert_eq!(next()["error"]["code"].as_i64(), Some(-32_002));
        assert!(next()["result"]["capabilities"]["diagnosticProvider"].is_object());
        let canceled = next();
        assert_eq!(canceled["id"].as_str(), Some("b"));
        assert_eq!(canceled["error"]["code"].as_i64(), Some(-32_800));
        let closed = next();
        assert_eq!(closed["id"].as_str(), Some("b"));
        assert!(closed.get("result").is_some_and(JsonValueTrait::is_null));
        assert_eq!(next()["error"]["code"].as_i64(), Some(-32_600));
        assert!(read_message(&mut output).is_none());
    }

    #[test]
    fn pull_diagnostics_refused_while_dependency_identity_unknown() {
        let (mut session, mut ingress, receiver) = spill_session();
        for i in 0..EVENT_BACKLOG {
            spill(&mut ingress, &open(&format!("{LIB}.{i}")));
        }
        let helper = format!("{LIB}.helper");
        spill(&mut ingress, &open(&helper));
        for i in 0..EVENT_BACKLOG {
            spill(&mut ingress, &did_close(&format!("{LIB}.{i}")));
        }
        drain_spill(&mut session, &receiver);
        assert!(session.open_identity_unknown().unwrap());
        assert!(!session.docs.open.contains_key(&helper));
        session
            .receive(&sonic_rs::to_vec(&diagnostic_request(LIB, 61)).unwrap())
            .unwrap();
        session.schedule().unwrap();
        if !session.submitted.is_empty() {
            finish_next(
                &mut session,
                LIB,
                Answer::Diagnostics(
                    json!([{"message":"dependency-diagnostic"}]),
                    blake3::hash(b"dependency"),
                    crate::lsp::responses::CompilerInputs::default(),
                ),
            );
        }
        let reply = take_reply(&mut session, 61);
        assert_eq!(reply["error"]["code"].as_i64(), Some(-32_801));
        spill(&mut ingress, &did_close(&helper));
        drain_spill(&mut session, &receiver);
        assert!(!session.open_identity_unknown().unwrap());
        session
            .receive(&sonic_rs::to_vec(&diagnostic_request(LIB, 62)).unwrap())
            .unwrap();
        session.schedule().unwrap();
        finish_next(
            &mut session,
            LIB,
            Answer::Diagnostics(
                json!([{"message":"recovered-diagnostic"}]),
                blake3::hash(b"recovered"),
                crate::lsp::responses::CompilerInputs::default(),
            ),
        );
        let reply = take_reply(&mut session, 62);
        assert_eq!(reply["result"]["kind"].as_str(), Some("full"));
        assert_eq!(
            reply["result"]["items"],
            json!([{"message":"recovered-diagnostic"}])
        );
    }

    #[test]
    fn adjacent_saves_retain_both_check_reports_for_pull() {
        let (mut session, _ingress, _receiver, files) =
            check_session("adjacent", &[("a.rs", "fn a() {}"), ("b.rs", "fn b() {}")]);
        assert!(
            Destinations::check(session.settings.as_ref().unwrap(), &session.docs.open).is_ok()
        );
        session
            .receive(&sonic_rs::to_vec(&did_save(&files[0])).unwrap())
            .unwrap();
        session
            .receive(&sonic_rs::to_vec(&did_save(&files[1])).unwrap())
            .unwrap();
        session.schedule().unwrap();
        finish_next(
            &mut session,
            &files[0],
            Answer::Json(json!([{"message":"a-check"}])),
        );
        session.schedule().unwrap();
        finish_next(
            &mut session,
            &files[1],
            Answer::Json(json!([{"message":"b-check"}])),
        );
        session
            .receive(&sonic_rs::to_vec(&diagnostic_request(&files[0], 61)).unwrap())
            .unwrap();
        session.schedule().unwrap();
        finish_next(
            &mut session,
            &files[0],
            Answer::Diagnostics(
                json!([{"message":"a-worker"}]),
                blake3::hash(b"a-worker"),
                crate::lsp::responses::CompilerInputs::default(),
            ),
        );
        let reply = take_reply(&mut session, 61);
        assert_eq!(reply["result"]["kind"].as_str(), Some("full"));
        assert_eq!(reply["result"]["items"], json!([{"message":"a-check"}]));
        session
            .receive(&sonic_rs::to_vec(&diagnostic_request(&files[1], 62)).unwrap())
            .unwrap();
        session.schedule().unwrap();
        finish_next(
            &mut session,
            &files[1],
            Answer::Diagnostics(
                json!([{"message":"b-worker"}]),
                blake3::hash(b"b-worker"),
                crate::lsp::responses::CompilerInputs::default(),
            ),
        );
        let reply = take_reply(&mut session, 62);
        assert_eq!(reply["result"]["kind"].as_str(), Some("full"));
        assert_eq!(reply["result"]["items"], json!([{"message":"b-check"}]));
        remove_check_root(&files[0]);
    }

    #[test]
    fn saturated_did_save_yields_check_intent_or_feedback() {
        let (mut session, mut ingress, receiver, files) =
            check_session("saturated", &[("lib.rs", "fn f() {}")]);
        assert!(session.settings.as_ref().unwrap().check_on_save);
        assert!(session.settings.as_ref().unwrap().trust.is_trusted());
        session
            .receive(&sonic_rs::to_vec(&did_save(&files[0])).unwrap())
            .unwrap();
        session.schedule().unwrap();
        finish_next(
            &mut session,
            &files[0],
            Answer::Json(json!([{"message":"control-check"}])),
        );
        drop(std::mem::take(&mut session.output));
        for _ in 0..EVENT_BACKLOG {
            ingress
                .admit(br#"{"jsonrpc":"2.0","method":"noop"}"#, &mut io::sink())
                .unwrap();
        }
        let mut ingress_output = Vec::new();
        ingress
            .admit(
                &sonic_rs::to_vec(&did_save(&files[0])).unwrap(),
                &mut ingress_output,
            )
            .unwrap();
        ingress
            .admit(
                &sonic_rs::to_vec(&did_save(&files[0])).unwrap(),
                &mut ingress_output,
            )
            .unwrap();
        drain_spill(&mut session, &receiver);
        session.resynchronize().unwrap();
        session.schedule().unwrap();
        let intents = session
            .submitted
            .iter()
            .filter(|(_, _, job)| job.path == files[0] && matches!(&job.op, Operation::Check))
            .count()
            + session
                .queue
                .iter()
                .filter(|job| job.path == files[0] && matches!(&job.op, Operation::Check))
                .count();
        let mut collected = frames(&session.output);
        collected.extend(frames(&ingress_output));
        let feedback = collected
            .iter()
            .any(|frame| frame["method"].as_str() == Some("window/logMessage"));
        assert!(intents <= 1);
        assert!(intents == 1 || feedback);
        remove_check_root(&files[0]);
    }

    #[test]
    fn overflowed_save_behind_queued_open_dispatches_after_open_or_reports_drop() {
        let (mut session, mut ingress, receiver, _files) = check_session("queued-open-save", &[]);
        assert!(session.settings.as_ref().unwrap().check_on_save);
        assert!(session.settings.as_ref().unwrap().trust.is_trusted());
        let root = session.settings.as_ref().unwrap().root.clone();
        let queued_path = Path::new(&root).join("queued.rs");
        std::fs::write(&queued_path, "fn queued() {}").unwrap();
        let file = queued_path.to_str().unwrap().to_owned();
        for _ in 0..EVENT_BACKLOG - 1 {
            ingress
                .admit(br#"{"jsonrpc":"2.0","method":"noop"}"#, &mut io::sink())
                .unwrap();
        }
        let queued_open = json!({"jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri(&file),"version":1,"text":"fn queued() {}"}}});
        ingress
            .admit(&sonic_rs::to_vec(&queued_open).unwrap(), &mut io::sink())
            .unwrap();
        assert!(!session.docs.open.contains_key(&file));
        let mut ingress_output = Vec::new();
        ingress
            .admit(
                &sonic_rs::to_vec(&did_save(&file)).unwrap(),
                &mut ingress_output,
            )
            .unwrap();
        assert!(!session.docs.open.contains_key(&file));
        drain_spill(&mut session, &receiver);
        session.resynchronize().unwrap();
        session.schedule().unwrap();
        let pinned_ok =
            Destinations::check(session.settings.as_ref().unwrap(), &session.docs.open).is_ok();
        let synced = session
            .docs
            .open
            .get(&file)
            .is_some_and(|doc| doc.synced && doc.overlay.text() == "fn queued() {}");
        let successor_count = session
            .submitted
            .iter()
            .filter(|(_, _, job)| job.path == file && matches!(job.op, Operation::Check))
            .count()
            + session
                .queue
                .iter()
                .filter(|job| job.path == file && matches!(job.op, Operation::Check))
                .count();
        let successor_text = session
            .submitted
            .iter()
            .find(|(_, _, job)| job.path == file && matches!(job.op, Operation::Check))
            .map(|(_, _, job)| {
                job.snapshot
                    .get(&file)
                    .map_or_else(String::new, |doc| doc.overlay.text().to_owned())
            })
            .or_else(|| {
                session
                    .queue
                    .iter()
                    .find(|job| job.path == file && matches!(job.op, Operation::Check))
                    .map(|job| {
                        job.snapshot
                            .get(&file)
                            .map_or_else(String::new, |doc| doc.overlay.text().to_owned())
                    })
            });
        let mut collected = frames(&session.output);
        collected.extend(frames(&ingress_output));
        let feedback = collected.iter().any(detects_drop_message);
        remove_check_root(&file);
        assert!(pinned_ok);
        assert!(synced);
        assert!(successor_count <= 1);
        assert!(
            (successor_count == 1 && successor_text.as_deref() == Some("fn queued() {}"))
                || feedback
        );
    }

    #[test]
    fn saturated_v2_save_behind_active_v1_check_yields_successor_or_drop_warning() {
        let (mut session, mut ingress, receiver, files) =
            check_session("saturated-v2-behind-v1", &[("lib.rs", "fn v1() {}")]);
        let file = files[0].clone();
        let v2_text = "fn v2_changed() {}";
        let check_enabled = session
            .settings
            .as_ref()
            .is_some_and(|settings| settings.check_on_save && settings.trust.is_trusted());
        session
            .receive(&sonic_rs::to_vec(&did_save(&file)).unwrap())
            .unwrap();
        session.schedule().unwrap();
        session
            .receive(&sonic_rs::to_vec(&did_change(&file, 2, v2_text)).unwrap())
            .unwrap();
        let v2_generation = session.docs.open[&file].overlay.document_generation();
        std::fs::write(&file, v2_text).unwrap();
        drop(std::mem::take(&mut session.output));
        for _ in 0..EVENT_BACKLOG {
            ingress
                .admit(br#"{"jsonrpc":"2.0","method":"noop"}"#, &mut io::sink())
                .unwrap();
        }
        let mut ingress_output = Vec::new();
        for _ in 0..2 {
            ingress
                .admit(
                    &sonic_rs::to_vec(&did_save(&file)).unwrap(),
                    &mut ingress_output,
                )
                .unwrap();
        }
        drain_spill(&mut session, &receiver);
        session.schedule().unwrap();
        let v1_running = session.submitted.len() == 1
            && session.submitted.front().is_some_and(|(_, _, job)| {
                job.path == file
                    && matches!(job.op, Operation::Check)
                    && job.snapshot.get(&file).is_some_and(|doc| {
                        doc.overlay.version() == 1 && doc.overlay.text() == "fn v1() {}"
                    })
            });
        finish_next(
            &mut session,
            &file,
            Answer::Json(json!([{"message":"v1-check"}])),
        );
        session.schedule().unwrap();
        session.schedule().unwrap();
        let successors: Vec<_> = session
            .submitted
            .iter()
            .filter(|(_, _, job)| job.path == file && matches!(job.op, Operation::Check))
            .map(|(_, _, job)| Arc::clone(job))
            .chain(
                session
                    .queue
                    .iter()
                    .filter(|job| job.path == file && matches!(job.op, Operation::Check))
                    .cloned(),
            )
            .collect();
        let successor_count = successors.len();
        let successor_matches = successor_count == 1
            && successors.first().is_some_and(|job| {
                job.snapshot.get(&file).is_some_and(|doc| {
                    doc.overlay.text() == v2_text
                        && doc.overlay.version() == 2
                        && doc.overlay.document_generation() == v2_generation
                })
            });
        let output = frames(&session.output);
        let ingress_frames = frames(&ingress_output);
        let dropped_warnings = output
            .iter()
            .chain(ingress_frames.iter())
            .filter(|frame| detects_drop_message(frame))
            .count();
        let stale_v1_saved = session.saved.get(&file).is_some_and(|report| {
            report.overlay.version() == 1 && report.items == json!([{"message":"v1-check"}])
        });
        remove_check_root(&file);
        assert!(check_enabled);
        assert!(v1_running);
        assert!(!stale_v1_saved);
        assert!(successor_count <= 1);
        assert!(dropped_warnings <= 1);
        assert!(successor_matches || dropped_warnings == 1);
    }

    #[test]
    fn completed_check_under_unknown_identity_is_not_repeated_on_recovery() {
        let (mut session, mut ingress, receiver, files) =
            check_session("completed-unknown", &[("lib.rs", "fn f() {}")]);
        let file = files[0].clone();
        assert!(
            Destinations::check(session.settings.as_ref().unwrap(), &session.docs.open).is_ok()
        );
        session
            .receive(&sonic_rs::to_vec(&did_save(&file)).unwrap())
            .unwrap();
        session.schedule().unwrap();
        assert_eq!(
            session
                .submitted
                .iter()
                .filter(|(_, _, job)| job.path == file && matches!(job.op, Operation::Check))
                .count(),
            1
        );
        for _ in 0..EVENT_BACKLOG {
            ingress
                .admit(br#"{"jsonrpc":"2.0","method":"noop"}"#, &mut io::sink())
                .unwrap();
        }
        let root = session.settings.as_ref().unwrap().root.clone();
        let helper = Path::new(&root)
            .join("helper.rs")
            .to_str()
            .unwrap()
            .to_owned();
        let helper_open = json!({"jsonrpc":"2.0","method":"textDocument/didOpen",
            "params":{"textDocument":{"uri":uri(&helper),"version":1,"text":"fn helper() {}"}}});
        ingress
            .admit(&sonic_rs::to_vec(&helper_open).unwrap(), &mut io::sink())
            .unwrap();
        assert!(session.open_identity_unknown().unwrap());
        finish_next(
            &mut session,
            &file,
            Answer::Json(json!([{"message":"completed-check"}])),
        );
        drop(std::mem::take(&mut session.output));
        drain_spill(&mut session, &receiver);
        session.resynchronize().unwrap();
        session.schedule().unwrap();
        let repeated = session
            .submitted
            .iter()
            .filter(|(_, _, job)| job.path == file && matches!(job.op, Operation::Check))
            .count()
            + session
                .queue
                .iter()
                .filter(|job| job.path == file && matches!(job.op, Operation::Check))
                .count();
        let recovered = !session.open_identity_unknown().unwrap();
        remove_check_root(&file);
        assert!(recovered);
        assert_eq!(repeated, 0);
    }
}
