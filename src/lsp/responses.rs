use std::collections::{BTreeSet, HashMap};
use std::ffi::OsStr;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Component, Path, PathBuf};
use std::sync::Arc;

use rustix::time::{ClockId, Timespec, clock_gettime};
use sonic_rs::{Value, json};

use super::protocol::{
    contained, error, invalid, range, resolve_document, resolve_overlay_read, uri,
};
use super::session::Settings;
use super::workers::{Job, Operation};
use crate::adapter::{
    AdapterDiagnostic, CompletionPayload, DocumentSymbolsPayload, FoldingRangesPayload,
    HoverPayload, InlayHintsPayload, LocationsPayload, OverlaySpan, RenamePayload,
    SEMANTIC_TOKEN_TYPES, SelectionRangesPayload, SemanticTokensPayload, SignatureHelpPayload,
    SnapshotHash, WorkspaceSymbolsPayload, WorkspaceTextEdit,
};
use crate::codegen_policy::OverlayInspection;
use crate::error::CrabinaryError;
use crate::execution::{CliCommand, CliRequest, coordinator_key};
use crate::plan::{TomlArena, TomlDoc, TomlLimits};
use crate::syntax::{Document, Snapshot, build_line_index};
use crate::wire::{StrListView, WireReader, WireWriter};

pub(super) enum Answer {
    Json(Value),
    References(Value, CompilerInputs),
    Diagnostics(Value, blake3::Hash, CompilerInputs),
    Rename(Result<RenamePayload, CrabinaryError>, CompilerInputs),
    Actions(Vec<(String, Vec<WorkspaceTextEdit>)>, CompilerInputs),
}

pub(super) fn stale() -> CrabinaryError {
    error(-32_801, "workspace changed; retry the request")
}

fn span_range(doc: &Document, span: &OverlaySpan) -> Result<Value, CrabinaryError> {
    if Path::new(&span.file) != doc.overlay.path() {
        return Err(invalid());
    }
    range(
        &doc.index,
        doc.overlay.text(),
        span.byte_start,
        span.byte_end,
    )
}

pub(super) fn closed_source(root: &Path, file: &str) -> Result<String, CrabinaryError> {
    let path = Path::new(file);
    let canonical = path.canonicalize().map_err(|_| stale())?;
    if !canonical.starts_with(root)
        || !canonical.metadata().is_ok_and(|meta| {
            meta.is_file()
                && usize::try_from(meta.len())
                    .is_ok_and(|size| size <= crate::wire::DEFAULT_MAX_FRAME_BYTES)
        })
    {
        return Err(stale());
    }
    std::fs::read_to_string(canonical).map_err(|_| stale())
}

pub(super) fn locations(job: &Job, spans: &[OverlaySpan]) -> Result<Value, CrabinaryError> {
    let mut rows = Vec::with_capacity(spans.len());
    for group in spans.chunk_by(|a, b| a.file == b.file) {
        let file = &group[0].file;
        let source;
        let index;
        let (map, text) = if let Some(doc) = job.snapshot.get(file) {
            (doc.index.as_ref(), doc.overlay.text())
        } else {
            source = closed_source(Path::new(&job.settings.root), file)?;
            index = build_line_index(&source)?;
            (&index, source.as_str())
        };
        let uri = uri(file);
        for span in group {
            let range = range(map, text, span.byte_start, span.byte_end)?;
            rows.push(json!({"uri":uri,"range":range}));
        }
    }
    Ok(json!(rows))
}

fn symbols(doc: &Document, bytes: &[u8]) -> Result<Value, CrabinaryError> {
    let mut values = Vec::new();
    for item in DocumentSymbolsPayload::from_payload_bytes(bytes)?
        .0
        .into_iter()
        .rev()
    {
        let children = values
            .len()
            .checked_sub(item.child_count as usize)
            .ok_or_else(invalid)?;
        let mut children = values.split_off(children);
        children.reverse();
        let full = span_range(doc, &item.span)?;
        let selection = span_range(doc, &item.selection_span)?;
        let mut value = json!({"name":item.name,"kind":item.kind,"range":full,"selectionRange":selection,"children":children});
        if let Some(detail) = item.detail {
            value["detail"] = json!(detail);
        }
        values.push(value);
    }
    values.reverse();
    Ok(json!(values))
}

fn point(doc: &Document, byte: u32) -> Result<(u32, u32), CrabinaryError> {
    doc.index
        .utf16_position(doc.overlay.text(), byte)
        .ok_or_else(invalid)
}

fn folds(job: &Job, bytes: &[u8]) -> Result<Value, CrabinaryError> {
    let doc = job.document()?;
    let features = &job.settings.features;
    let mut values = Vec::new();
    for item in FoldingRangesPayload::from_payload_bytes(bytes)?.0 {
        if Some(values.len()) == features.fold_limit {
            break;
        }
        let (line, column) = point(doc, item.byte_start)?;
        let (end, last) = point(doc, item.byte_end)?;
        if item.byte_end <= item.byte_start || (features.line_only && line == end) {
            continue;
        }
        let kind = match item.kind {
            0 => "region",
            1 => "comment",
            2 => "imports",
            _ => return Err(invalid()),
        };
        let mut value = json!({"startLine":line,"endLine":end,"kind":kind});
        if !features.line_only {
            value["startCharacter"] = json!(column);
            value["endCharacter"] = json!(last);
        }
        values.push(value);
    }
    Ok(json!(values))
}

fn selections(doc: &Document, bytes: &[u8], offsets: &[u32]) -> Result<Value, CrabinaryError> {
    let nodes = SelectionRangesPayload::from_payload_bytes(bytes)?.0;
    let mut values = Vec::with_capacity(offsets.len());
    let mut first = 0;
    for &offset in offsets {
        let mut last = first;
        let mut child = (offset, offset);
        loop {
            let node = nodes.get(last).ok_or_else(invalid)?;
            if node.byte_start > child.0 || node.byte_end < child.1 || last - first >= 128 {
                return Err(invalid());
            }
            child = (node.byte_start, node.byte_end);
            let Some(parent) = node.parent else { break };
            if usize::try_from(parent).ok() != Some(last + 1) {
                return Err(invalid());
            }
            last += 1;
        }
        let mut parent = None;
        for node in nodes[first..=last].iter().rev() {
            let span = range(
                &doc.index,
                doc.overlay.text(),
                node.byte_start,
                node.byte_end,
            )?;
            let mut value = json!({"range":span});
            if let Some(enclosing) = parent {
                value["parent"] = enclosing;
            }
            parent = Some(value);
        }
        values.push(parent.ok_or_else(invalid)?);
        first = last + 1;
    }
    if first != nodes.len() {
        return Err(invalid());
    }
    Ok(json!(values))
}

fn tokens(job: &Job, bytes: &[u8]) -> Result<Value, CrabinaryError> {
    let doc = job.document()?;
    let legend = &job.settings.features.tokens;
    let mut encoded = Vec::new();
    let (mut previous, mut column, mut last) = (0, 0, 0);
    for token in SemanticTokensPayload::from_payload_bytes(bytes)?.0 {
        let index = usize::try_from(token.token_type).map_err(|_| invalid())?;
        let kind = SEMANTIC_TOKEN_TYPES.get(index).ok_or_else(invalid)?;
        let Some(tag) = legend.iter().position(|name| name == kind) else {
            continue;
        };
        let end = token
            .byte_start
            .checked_add(token.byte_len)
            .ok_or_else(invalid)?;
        let (line, start) = point(doc, token.byte_start)?;
        let (end_line, finish) = point(doc, end)?;
        if line != end_line || token.byte_len == 0 || token.byte_start < last {
            continue;
        }
        let delta = if previous == line {
            start - column
        } else {
            start
        };
        encoded.extend([
            line - previous,
            delta,
            finish - start,
            u32::try_from(tag).map_err(|_| invalid())?,
            0,
        ]);
        (previous, column, last) = (line, start, end);
    }
    Ok(json!({"data":encoded}))
}

fn hints(doc: &Document, bytes: &[u8], start: u32, end: u32) -> Result<Value, CrabinaryError> {
    let mut values = Vec::new();
    for hint in InlayHintsPayload::from_payload_bytes(bytes)?.0 {
        if !(start..=end).contains(&hint.byte_offset) {
            continue;
        }
        let (line, character) = point(doc, hint.byte_offset)?;
        values.push(json!({
            "position":{"line":line,"character":character},"label":hint.label,"kind":hint.kind,
            "paddingLeft":hint.padding_left,"paddingRight":hint.padding_right
        }));
    }
    Ok(json!(values))
}

fn workspace_symbols(job: &Job, bytes: &[u8]) -> Result<Value, CrabinaryError> {
    let symbols = WorkspaceSymbolsPayload::from_payload_bytes(bytes)?.0;
    let mut values = Vec::with_capacity(symbols.len());
    let mut closed = HashMap::new();
    for item in symbols {
        let span = &item.span;
        let file = &span.file;
        let region = if let Some(doc) = job.snapshot.get(file) {
            span_range(doc, span)?
        } else {
            let (source, index) = match closed.entry(file.clone()) {
                std::collections::hash_map::Entry::Occupied(entry) => entry.into_mut(),
                std::collections::hash_map::Entry::Vacant(entry) => {
                    let source = closed_source(Path::new(&job.settings.root), file)?;
                    let index = build_line_index(&source)?;
                    entry.insert((source, index))
                }
            };
            range(index, source, span.byte_start, span.byte_end)?
        };
        let mut value = json!({"name":item.name,"kind":item.kind,
            "location":{"uri":uri(file),"range":region}});
        if let Some(container) = item.container {
            value["containerName"] = json!(container);
        }
        values.push(value);
    }
    Ok(json!(values))
}

pub(super) fn diagnostics(
    doc: &Document,
    items: Vec<AdapterDiagnostic>,
) -> Result<Value, CrabinaryError> {
    let mut values = Vec::with_capacity(items.len());
    for item in items {
        if Path::new(&item.file) != doc.overlay.path() {
            continue;
        }
        let range = range(
            &doc.index,
            doc.overlay.text(),
            item.byte_start,
            item.byte_end,
        )?;
        let mut value =
            json!({"range":range,"severity":item.severity,"message":item.message,"source":"rustc"});
        if let Some(code) = item.code {
            value["code"] = json!(code);
        }
        values.push(value);
    }
    Ok(json!(values))
}

fn completion(bytes: &[u8], complete: bool) -> Result<Value, CrabinaryError> {
    let payload = CompletionPayload::from_payload_bytes(bytes)?;
    let items = payload
        .items
        .into_iter()
        .map(|item| {
            let mut value = json!({"label":item.label,"kind":item.kind,"sortText":item.sort_key});
            if let Some(detail) = item.detail {
                value["detail"] = json!(detail);
            }
            if let Some(text) = item.insert_text {
                value["insertText"] = json!(text);
            }
            value
        })
        .collect::<Vec<_>>();
    Ok(json!({"isIncomplete":!complete || payload.is_incomplete,"items":items}))
}

fn signatures(bytes: &[u8]) -> Result<Value, CrabinaryError> {
    let payload = SignatureHelpPayload::from_payload_bytes(bytes)?;
    if payload.signatures.is_empty() {
        return Ok(json!(null));
    }
    let mut signatures = Vec::with_capacity(payload.signatures.len());
    for signature in payload.signatures {
        let mut parameters = Vec::with_capacity(signature.params.len());
        for param in signature.params {
            let label = signature
                .label
                .get(param.label_start as usize..param.label_end as usize)
                .ok_or_else(invalid)?;
            parameters.push(json!({"label":label}));
        }
        let mut value = json!({"label":signature.label,"parameters":parameters});
        if let Some(text) = signature.documentation {
            value["documentation"] = json!(text);
        }
        signatures.push(value);
    }
    Ok(
        json!({"signatures":signatures,"activeSignature":payload.active_signature,"activeParameter":payload.active_parameter}),
    )
}

pub(super) fn hover(doc: &Document, hover: HoverPayload) -> Result<Answer, CrabinaryError> {
    Ok(Answer::Json(match (hover.contents, hover.span) {
        (Some(contents), Some(span)) => {
            json!({"contents":{"kind":"plaintext","value":contents},"range":span_range(doc,&span)?})
        }
        _ => json!(null),
    }))
}

#[derive(PartialEq, Eq, PartialOrd, Ord)]
enum Observation {
    Absent,
    Exists,
    Content(SnapshotHash),
    Resolved(SnapshotHash),
    OverlayContent([u8; 64]),
    OverlayExists(SnapshotHash),
}

impl Observation {
    fn parts(&self) -> (u8, &[u8]) {
        match self {
            Self::Absent => (0, &[]),
            Self::Exists => (1, &[]),
            Self::Content(hash) => (2, hash.as_bytes()),
            Self::Resolved(hash) => (3, hash.as_bytes()),
            Self::OverlayContent(bytes) => (4, bytes),
            Self::OverlayExists(hash) => (5, hash.as_bytes()),
        }
    }

    fn current(&self, path: &Path) -> bool {
        match self {
            Self::Absent => matches!(path.try_exists(), Ok(false)),
            Self::Exists => matches!(path.try_exists(), Ok(true)),
            Self::Content(hash) => file_hash(path).is_ok_and(|now| now == *hash),
            Self::OverlayContent(bytes) => resolve_overlay_read(path).is_some_and(|now| {
                blake3::hash(now.as_os_str().as_bytes()).as_bytes()[..] == bytes[32..]
            }),
            Self::OverlayExists(hash) => resolve_overlay_read(path)
                .is_some_and(|now| SnapshotHash::hash_bytes(now.as_os_str().as_bytes()) == *hash),
            Self::Resolved(hash) => path
                .canonicalize()
                .is_ok_and(|now| SnapshotHash::hash_bytes(now.as_os_str().as_bytes()) == *hash),
        }
    }
}

#[derive(Default)]
pub(super) struct CompilerInputs(BTreeSet<(PathBuf, Observation)>);

impl CompilerInputs {
    const MAGIC: &[u8; 8] = b"CBINPUT1";

    pub(super) fn for_inspection(
        op: &Operation,
        complete: bool,
        payload: &mut Vec<u8>,
    ) -> Result<Self, CrabinaryError> {
        let incomplete_rename = !complete && matches!(op, Operation::Rename(..));
        Self::decode(payload).map_err(|_| {
            if !incomplete_rename {
                return error(-32_803, "compiler input evidence unavailable");
            }
            if let Ok(refusal) = RenamePayload::from_payload_bytes(payload)
                && refusal.edits.is_empty()
                && refusal.refusal_reason.as_deref()
                    == Some("analysis inputs changed; retry the rename")
            {
                return stale();
            }
            error(-32_803, "analysis is incomplete")
        })
    }

    fn covers(&self, target: &Path, expected: SnapshotHash) -> bool {
        let identity = SnapshotHash::hash_bytes(target.as_os_str().as_bytes());
        self.0.iter().zip(self.0.iter().skip(1)).any(
            |((path, content), (resolved, destination))| {
                path == resolved
                    && *content == Observation::Content(expected)
                    && *destination == Observation::Resolved(identity)
            },
        )
    }

    pub(super) fn content_aliases(&self, file: &Path, expected: SnapshotHash) -> Vec<&Path> {
        let Some(destination) = resolve_overlay_read(file) else {
            return Vec::new();
        };
        let identity = SnapshotHash::hash_bytes(destination.as_os_str().as_bytes());
        let mut aliases = BTreeSet::new();
        for (recorded, observation) in &self.0 {
            if let Observation::OverlayContent(bytes) = observation
                && bytes[..32] == expected.as_bytes()[..]
                && bytes[32..] == identity.as_bytes()[..]
            {
                aliases.insert(recorded.as_path());
            }
        }
        for ((path, content), (resolved_path, recorded)) in self.0.iter().zip(self.0.iter().skip(1))
        {
            if path == resolved_path
                && *content == Observation::Content(expected)
                && *recorded == Observation::Resolved(identity)
            {
                aliases.insert(path.as_path());
            }
        }
        aliases.into_iter().collect()
    }

    pub(super) fn decode(payload: &mut Vec<u8>) -> Result<Self, CrabinaryError> {
        let mut reader = WireReader::new(payload);
        if reader.read_exact_slice(Self::MAGIC.len())? != Self::MAGIC {
            return Err(stale());
        }
        let mut inputs = Self::default();
        for _ in 0..reader.read_count()? {
            let path = Path::new(OsStr::from_bytes(reader.read_bytes()?));
            if !path.is_absolute() {
                return Err(stale());
            }
            let observation = match reader.read_u8()? {
                0 => Observation::Absent,
                1 => Observation::Exists,
                2 => Observation::Content(SnapshotHash::from_bytes(reader.read_array()?)),
                3 => Observation::Resolved(SnapshotHash::from_bytes(reader.read_array()?)),
                4 => Observation::OverlayContent(reader.read_array()?),
                5 => Observation::OverlayExists(SnapshotHash::from_bytes(reader.read_array()?)),
                _ => return Err(stale()),
            };
            inputs.0.insert((path.to_owned(), observation));
        }
        let offset = reader.offset();
        payload.drain(..offset);
        Ok(inputs)
    }

    pub(super) fn encode(&self, writer: &mut WireWriter<'_>) -> Result<(), CrabinaryError> {
        writer.write_raw(Self::MAGIC);
        writer.write_count(self.0.len())?;
        for (path, observation) in &self.0 {
            let (tag, bytes) = observation.parts();
            writer.write_bytes(path.as_os_str().as_bytes())?;
            writer.write_u8(tag);
            writer.write_raw(bytes);
        }
        Ok(())
    }

    pub(super) fn record(&mut self, path: &Path, hash: Option<SnapshotHash>) {
        let observation = hash.map_or(Observation::Absent, Observation::Content);
        self.0.insert((path.to_owned(), observation));
    }

    pub(super) fn extend(&mut self, other: Self) {
        self.0.extend(other.0);
    }

    pub(super) fn current(&self) -> bool {
        self.0.iter().all(|(path, read)| read.current(path))
    }

    fn hash_into(&self, scope: &mut blake3::Hasher) {
        for (path, observation) in &self.0 {
            let path = path.as_os_str().as_bytes();
            let (tag, bytes) = observation.parts();
            scope
                .update(&(path.len() as u64).to_le_bytes())
                .update(path)
                .update(&[tag])
                .update(bytes);
        }
    }
}

#[derive(PartialEq, Eq)]
pub(super) struct DiagnosticInputs(Option<blake3::Hash>);

impl DiagnosticInputs {
    pub(super) fn capture(job: &Job, args: StrListView<'_>) -> Result<Self, CrabinaryError> {
        if !matches!(job.op, Operation::Diagnostic) {
            return Ok(Self(None));
        }
        let root = Path::new(&job.settings.root);
        let mut scope = blake3::Hasher::new();
        scope.update(configuration_hash(root, &job.snapshot)?.as_bytes());
        for arg in args.iter() {
            scope
                .update(&(arg.len() as u64).to_le_bytes())
                .update(arg.as_bytes());
        }
        Ok(Self(Some(scope.finalize())))
    }

    pub(super) fn finish(
        self,
        job: &Job,
        reply: OverlayInspection,
        args: StrListView<'_>,
        reads: CompilerInputs,
    ) -> Result<Answer, CrabinaryError> {
        if self.0.is_some() && self != Self::capture(job, args)? {
            return Err(stale());
        }
        inspect_with_inputs(job, reply, None, (self, reads))
    }
}

pub(super) fn inspection(
    job: &Job,
    reply: OverlayInspection,
    definition: Option<OverlaySpan>,
) -> Result<Answer, CrabinaryError> {
    let inputs = DiagnosticInputs::capture(job, StrListView::EMPTY)?;
    inspect_with_inputs(job, reply, definition, (inputs, CompilerInputs::default()))
}

fn inspect_with_inputs(
    job: &Job,
    reply: OverlayInspection,
    definition: Option<OverlaySpan>,
    (inputs, reads): (DiagnosticInputs, CompilerInputs),
) -> Result<Answer, CrabinaryError> {
    let doc = job.document()?;
    let bytes = &reply.payload;
    if !reply.complete && bytes.is_empty() && reply.diagnostics.is_empty() {
        return Err(error(-32_803, "analysis limit reached"));
    }
    let result = match &job.op {
        Operation::Symbols => symbols(doc, bytes)?,
        Operation::Folding => folds(job, bytes)?,
        Operation::Selection(offsets) => selections(doc, bytes, offsets)?,
        Operation::Tokens => tokens(job, bytes)?,
        Operation::Hints(start, end) => hints(doc, bytes, *start, *end)?,
        Operation::WorkspaceSymbols(_) => workspace_symbols(job, bytes)?,
        Operation::Diagnostic => {
            let items = diagnostics(doc, reply.diagnostics)?;
            let mut scope = blake3::Hasher::new();
            scope
                .update(inputs.0.ok_or_else(invalid)?.as_bytes())
                .update(&[u8::from(reply.complete)]);
            reads.hash_into(&mut scope);
            return Ok(Answer::Diagnostics(items, scope.finalize(), reads));
        }
        Operation::Definition(_) => {
            let mut spans = LocationsPayload::from_payload_bytes(bytes)?.0;
            if let Some(declaration) = definition {
                spans.retain(|span| *span != declaration);
            }
            locations(job, &spans)?
        }
        Operation::References { .. } => {
            let mut spans = LocationsPayload::from_payload_bytes(bytes)?.0;
            if let Some(declaration) = definition {
                spans.retain(|span| *span != declaration);
            }
            let value = locations(job, &spans)?;
            return Ok(Answer::References(value, reads));
        }
        Operation::Hover(_) => return Err(error(-32_803, "hover analysis incomplete")),
        Operation::Prepare(offset) => {
            let spans = LocationsPayload::from_payload_bytes(bytes)?;
            let mut matches = spans
                .0
                .iter()
                .filter(|s| s.file == job.path && (s.byte_start..=s.byte_end).contains(offset));
            match (matches.next(), matches.next()) {
                (Some(span), None) if reply.complete => span_range(doc, span)?,
                _ => json!(null),
            }
        }
        Operation::Rename(_, new_name) => {
            if !reply.complete {
                return Err(error(-32_803, "analysis is incomplete"));
            }
            let payload = RenamePayload::from_payload_bytes(bytes)?;
            if payload.edits.iter().any(|edit| edit.new_text != *new_name) {
                return Err(stale());
            }
            return Ok(Answer::Rename(Ok(payload), reads));
        }
        Operation::Completion(_) => completion(bytes, reply.complete)?,
        Operation::Signature(_) => signatures(bytes)?,
        Operation::Format | Operation::Check | Operation::CodeActions(..) => return Err(invalid()),
    };
    Ok(Answer::Json(result))
}

enum DestinationScope {
    Editor,
    Rename(Timespec),
    Saved,
}

pub(super) struct Destinations {
    open: HashMap<PathBuf, PathBuf>,
    scope: DestinationScope,
    pub(super) sources: blake3::Hash,
}

impl Destinations {
    fn open_paths(
        root: &Path,
        snapshot: &Snapshot,
    ) -> Result<HashMap<PathBuf, PathBuf>, CrabinaryError> {
        let mut open = HashMap::with_capacity(snapshot.len());
        for (file, doc) in snapshot.iter() {
            let path = Path::new(file);
            let target = resolve_document(path).ok_or_else(stale)?;
            if !doc.synced
                || !target.starts_with(root)
                || open.insert(target, path.to_owned()).is_some()
            {
                return Err(stale());
            }
        }
        Ok(open)
    }

    pub(super) fn capture(
        root: &Path,
        snapshot: &Snapshot,
        op: &Operation,
    ) -> Result<Self, CrabinaryError> {
        let scope = if matches!(op, Operation::Rename(..)) {
            DestinationScope::Rename(clock_gettime(ClockId::Realtime))
        } else {
            DestinationScope::Editor
        };
        let open = Self::open_paths(root, snapshot)?;
        let sources = if matches!(op, Operation::Format) {
            blake3::hash(&[])
        } else if matches!(
            op,
            Operation::Rename(..) | Operation::References { .. } | Operation::CodeActions(..)
        ) {
            target_discovery_hash(root, snapshot)?
        } else {
            configuration_hash(root, snapshot)?
        };
        Ok(Self {
            open,
            scope,
            sources,
        })
    }

    pub(super) fn check(settings: &Settings, snapshot: &Snapshot) -> Result<Self, CrabinaryError> {
        let root = Path::new(&settings.root);
        let open = Self::open_paths(root, snapshot)?;
        let key = coordinator_key(&CliRequest {
            command: CliCommand::Check,
            workspace_root: root.to_owned(),
            args: Vec::new(),
            trust: settings.trust.clone(),
        })?;
        let mut sources = blake3::Hasher::new();
        sources
            .update(key.snapshot.0.as_bytes())
            .update(key.config_id.0.as_bytes())
            .update(key.requested_outputs_hash.as_bytes());
        Ok(Self {
            open,
            scope: DestinationScope::Saved,
            sources: sources.finalize(),
        })
    }

    pub(super) fn current(&self, job: &Job) -> bool {
        match self.scope {
            DestinationScope::Editor | DestinationScope::Rename(_) => {
                Self::capture(Path::new(&job.settings.root), &job.snapshot, &job.op)
            }
            DestinationScope::Saved => Self::check(&job.settings, &job.snapshot),
        }
        .is_ok_and(|now| now.open == self.open && now.sources == self.sources)
    }

    pub(super) fn saved(&self, snapshot: &Snapshot) -> bool {
        self.open.iter().all(|(target, path)| {
            let Some(doc) = path.to_str().and_then(|file| snapshot.get(file)) else {
                return false;
            };
            target.metadata().is_ok_and(|meta| {
                meta.is_file() && usize::try_from(meta.len()).ok() == Some(doc.overlay.text().len())
            }) && std::fs::read(target).is_ok_and(|bytes| bytes == doc.overlay.text().as_bytes())
        })
    }

    pub(super) fn matches_reads(&self, snapshot: &Snapshot, inputs: &CompilerInputs) -> bool {
        inputs.0.iter().all(|(path, read)| {
            let open = || {
                let destination = resolve_overlay_read(path)?;
                let file = self.open.get(&destination)?.to_str()?;
                Some(snapshot.get(file)?.overlay.overlay_hash())
            };
            match read {
                Observation::Absent => open().is_none(),
                Observation::Content(hash) => open().is_none_or(|actual| actual == *hash),
                Observation::OverlayContent(bytes) => {
                    open().is_some_and(|actual| actual.as_bytes()[..] == bytes[..32])
                }
                Observation::OverlayExists(_) => open().is_some(),
                Observation::Exists | Observation::Resolved(_) => true,
            }
        })
    }

    pub(super) fn validate_rename(
        &self,
        edits: &[WorkspaceTextEdit],
        inputs: &CompilerInputs,
    ) -> Result<(), CrabinaryError> {
        let DestinationScope::Rename(dispatch) = self.scope else {
            return Err(stale());
        };
        let changed = |meta: &std::fs::Metadata| {
            (meta.ctime(), meta.ctime_nsec()) > (dispatch.tv_sec, dispatch.tv_nsec)
        };
        for (path, observation) in &inputs.0 {
            if !matches!(observation, Observation::Content(_) | Observation::Exists) {
                continue;
            }
            let meta = path.symlink_metadata().map_err(|_| stale())?;
            if changed(&meta)
                || meta.is_symlink() && changed(&path.metadata().map_err(|_| stale())?)
            {
                return Err(stale());
            }
        }
        if !self.permits(edits, Some(inputs)) {
            return Err(error(-32_803, "cannot protect the requested edits"));
        }
        Ok(())
    }

    fn permits(&self, edits: &[WorkspaceTextEdit], inputs: Option<&CompilerInputs>) -> bool {
        edits.chunk_by(|a, b| a.file == b.file).all(|group| {
            let edit = &group[0];
            let path = Path::new(&edit.file);
            let Some(expected) = edit.expected_file_hash else {
                return false;
            };
            if group
                .iter()
                .any(|item| item.expected_file_hash != Some(expected))
            {
                return false;
            }
            let Some(target) = resolve_document(path) else {
                return false;
            };
            if let Some(name) = self.open.get(&target) {
                if name.as_path() != path {
                    return false;
                }
            } else if let Some(reads) = inputs
                && !reads.covers(&target, expected)
            {
                return false;
            }
            match target.metadata() {
                Ok(meta) => meta.is_file() && !meta.permissions().readonly(),
                Err(err) => {
                    err.kind() == std::io::ErrorKind::NotFound && self.open.contains_key(&target)
                }
            }
        })
    }
}

fn can_add_target(root: &Path, path: &Path) -> bool {
    if path.ends_with("Cargo.toml") {
        return true;
    }
    let Some(package) = manifest_dir(root, path) else {
        return false;
    };
    let normalized = lexical_normalize(path);
    let Ok(rel) = normalized.strip_prefix(lexical_normalize(&package)) else {
        return false;
    };
    rel == Path::new("build.rs")
        || ["lib", "bin", "test", "example", "bench"]
            .iter()
            .copied()
            .any(|section| package_shape(rel, section))
}

fn target_section(dir: &Path, path: &Path) -> Option<(&'static str, &'static str)> {
    if path.extension().is_none_or(|ext| ext != "rs") {
        return None;
    }
    let normalized = lexical_normalize(path);
    let normalized_dir = lexical_normalize(dir);
    let rel = normalized.strip_prefix(&normalized_dir).ok()?;
    for (section, field) in [
        ("lib", "autolib"),
        ("bin", "autobins"),
        ("test", "autotests"),
        ("example", "autoexamples"),
        ("bench", "autobenches"),
    ] {
        if package_shape(rel, section) {
            return Some((section, field));
        }
    }
    None
}

fn lexical_normalize(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for component in path.components() {
        match component {
            Component::CurDir => {}
            Component::ParentDir if out.has_root() || out.file_name().is_some() => {
                out.pop();
            }
            _ => out.push(component.as_os_str()),
        }
    }
    out
}

fn folder_for(section: &str) -> &'static str {
    match section {
        "bin" => "src/bin",
        "test" => "tests",
        "example" => "examples",
        "bench" => "benches",
        _ => "",
    }
}

fn folder_shape(rel: &Path) -> bool {
    let parts: Vec<_> = rel.iter().collect();
    match parts.as_slice() {
        [file] => Path::new(file).extension().is_some_and(|ext| ext == "rs"),
        [_, main] => main.to_str() == Some("main.rs"),
        _ => false,
    }
}

fn package_shape(rel: &Path, section: &str) -> bool {
    match section {
        "lib" => rel == Path::new("src/lib.rs"),
        "bin" => {
            rel == Path::new("src/main.rs") || rel.strip_prefix("src/bin").is_ok_and(folder_shape)
        }
        "test" | "example" | "bench" => rel
            .strip_prefix(folder_for(section))
            .is_ok_and(folder_shape),
        _ => false,
    }
}

struct ManifestTargets {
    dir: PathBuf,
    auto: HashMap<&'static str, bool>,
    explicit: HashMap<&'static str, BTreeSet<PathBuf>>,
    explicit_resolved: HashMap<&'static str, BTreeSet<PathBuf>>,
    resolved_folders: HashMap<&'static str, BTreeSet<PathBuf>>,
    resolved_subfolders: HashMap<&'static str, BTreeSet<PathBuf>>,
    lib_declared: bool,
    build_script: Option<PathBuf>,
    build_resolved: Option<PathBuf>,
}

impl ManifestTargets {
    fn explicit_paths(
        dir: &Path,
        section: &str,
        entries: Option<crate::plan::TomlNode<'_>>,
        package_name: Option<&str>,
        scratch: &mut String,
    ) -> (BTreeSet<PathBuf>, bool) {
        let mut paths = BTreeSet::new();
        if section == "lib" {
            let Some(table) = entries.and_then(|node| node.is_table().then_some(node)) else {
                return (paths, false);
            };
            match table
                .get("path")
                .and_then(|node| node.as_str(&mut *scratch).ok())
            {
                Some(path) => {
                    paths.insert(lexical_normalize(&dir.join(path)));
                }
                None => {
                    paths.insert(dir.join("src/lib.rs"));
                }
            }
            return (paths, true);
        }
        let Some(array) = entries.and_then(|node| node.is_array().then_some(node)) else {
            return (paths, false);
        };
        for table in array.children() {
            if !table.is_table() {
                continue;
            }
            let name = table
                .get("name")
                .and_then(|node| node.as_str(&mut *scratch).ok())
                .map(str::to_owned);
            let declared = table
                .get("path")
                .and_then(|node| node.as_str(&mut *scratch).ok())
                .map(str::to_owned);
            if let Some(path) = declared {
                paths.insert(lexical_normalize(&dir.join(path)));
            } else if let Some(name) = name {
                let folder = dir.join(folder_for(section));
                paths.insert(folder.join(format!("{name}.rs")));
                paths.insert(folder.join(&name).join("main.rs"));
                if section == "bin" && package_name == Some(name.as_str()) {
                    paths.insert(dir.join("src/main.rs"));
                }
            }
        }
        (paths, false)
    }

    fn load(dir: &Path) -> Option<Self> {
        let source = std::fs::read_to_string(dir.join("Cargo.toml")).ok()?;
        let mut arena = TomlArena::new();
        let doc = TomlDoc::parse_into(&source, TomlLimits::CARGO, &mut arena).ok()?;
        let root = doc.root();
        let pkg = root.get("package");
        let mut scratch = String::new();
        let package_name = pkg
            .and_then(|node| node.get("name"))
            .and_then(|node| node.as_str(&mut scratch).ok())
            .map(str::to_owned);
        let edition = match pkg.and_then(|node| node.get("edition")) {
            None => Some("2015".to_owned()),
            Some(node) => node.as_str(&mut scratch).ok().map(str::to_owned),
        };
        let default_with_entries = edition.as_deref() != Some("2015");
        let build_node = pkg.and_then(|node| node.get("build"));
        let build_script = if build_node.and_then(crate::plan::TomlNode::as_bool) == Some(false) {
            None
        } else if let Some(path) = build_node
            .and_then(|node| node.as_str(&mut scratch).ok())
            .map(str::to_owned)
        {
            Some(lexical_normalize(&dir.join(path)))
        } else {
            Some(dir.join("build.rs"))
        };
        let build_resolved = build_script.as_deref().and_then(resolve_overlay_read);
        let mut targets = Self {
            dir: dir.to_owned(),
            auto: HashMap::new(),
            explicit: HashMap::new(),
            explicit_resolved: HashMap::new(),
            resolved_folders: HashMap::new(),
            resolved_subfolders: HashMap::new(),
            lib_declared: false,
            build_script,
            build_resolved,
        };
        for (section, field) in [
            ("lib", "autolib"),
            ("bin", "autobins"),
            ("test", "autotests"),
            ("example", "autoexamples"),
            ("bench", "autobenches"),
        ] {
            let entries = root.get(section);
            let enabled = pkg
                .and_then(|node| node.get(field))
                .and_then(crate::plan::TomlNode::as_bool)
                .unwrap_or(entries.is_none() || default_with_entries);
            targets.auto.insert(section, enabled);
            let (paths, lib_declared) =
                Self::explicit_paths(dir, section, entries, package_name.as_deref(), &mut scratch);
            targets.lib_declared |= lib_declared;
            let resolved = paths
                .iter()
                .filter_map(|path| resolve_document(path))
                .collect();
            targets.explicit_resolved.insert(section, resolved);
            targets.explicit.insert(section, paths);
            let (folders, subfolders) = Self::resolved_roots(dir, section);
            targets.resolved_folders.insert(section, folders);
            targets.resolved_subfolders.insert(section, subfolders);
        }
        Some(targets)
    }

    fn resolved_roots(dir: &Path, section: &str) -> (BTreeSet<PathBuf>, BTreeSet<PathBuf>) {
        let folder = folder_for(section);
        if folder.is_empty() {
            return (BTreeSet::new(), BTreeSet::new());
        }
        let Ok(canon) = dir.canonicalize() else {
            return (BTreeSet::new(), BTreeSet::new());
        };
        let folder_path = dir.join(folder);
        let Some(folder_resolved) = resolve_document(&folder_path) else {
            return (BTreeSet::new(), BTreeSet::new());
        };
        if !folder_resolved.starts_with(&canon) {
            return (BTreeSet::new(), BTreeSet::new());
        }
        let mut subfolders = BTreeSet::new();
        if let Ok(entries) = std::fs::read_dir(&folder_path) {
            for entry in entries {
                let Ok(entry) = entry else { continue };
                let path = entry.path();
                if path.is_dir()
                    && let Some(resolved) = resolve_document(&path)
                    && resolved.starts_with(&canon)
                {
                    subfolders.insert(resolved);
                }
            }
        }
        (BTreeSet::from([folder_resolved]), subfolders)
    }

    fn resolved_shape(&self, resolved: &Path, section: &str) -> bool {
        if resolved.extension().is_none_or(|ext| ext != "rs") {
            return false;
        }
        let Some(parent) = resolved.parent() else {
            return false;
        };
        if self
            .resolved_folders
            .get(section)
            .is_some_and(|set| set.contains(parent))
        {
            return true;
        }
        if resolved.file_name().and_then(|name| name.to_str()) != Some("main.rs") {
            return false;
        }
        if self
            .resolved_subfolders
            .get(section)
            .is_some_and(|set| set.contains(parent))
        {
            return true;
        }
        parent.parent().is_some_and(|grandparent| {
            self.resolved_folders
                .get(section)
                .is_some_and(|set| set.contains(grandparent))
        })
    }

    fn explicit_match(&self, path: &Path, section: &str) -> bool {
        if self
            .explicit
            .get(section)
            .is_some_and(|set| set.contains(&lexical_normalize(path)))
        {
            return true;
        }
        resolve_document(path).is_some_and(|resolved| {
            self.explicit_resolved
                .get(section)
                .is_some_and(|set| set.contains(&resolved))
        })
    }

    fn is_build_script(&self, path: &Path) -> bool {
        self.build_script
            .as_deref()
            .is_some_and(|script| lexical_normalize(script) == lexical_normalize(path))
            || self.build_resolved.as_deref().is_some_and(|resolved| {
                resolved == path || resolve_document(path).as_deref() == Some(resolved)
            })
    }

    fn is_default_build(&self, path: &Path) -> bool {
        let default = self.dir.join("build.rs");
        lexical_normalize(&default) == lexical_normalize(path)
    }

    fn conventional(&self, path: &Path, section: &str) -> bool {
        let normalized = lexical_normalize(path);
        if let Ok(rel) = normalized.strip_prefix(lexical_normalize(&self.dir))
            && package_shape(rel, section)
        {
            return true;
        }
        let Some(resolved) = resolve_document(path) else {
            return false;
        };
        if let Ok(canon) = self.dir.canonicalize()
            && let Ok(rel) = resolved.strip_prefix(&canon)
            && package_shape(rel, section)
        {
            return true;
        }
        self.resolved_shape(&resolved, section)
    }

    fn allows(&self, path: &Path) -> bool {
        if self.is_build_script(path) {
            return true;
        }
        if self.is_default_build(path) {
            return ["lib", "bin", "test", "example", "bench"]
                .into_iter()
                .any(|section| self.explicit_match(path, section));
        }
        let Some((section, _)) = target_section(&self.dir, path) else {
            return true;
        };
        if section == "lib" && self.lib_declared {
            return self.explicit_match(path, section);
        }
        if self.auto.get(section).copied().unwrap_or(true) {
            self.conventional(path, section)
        } else {
            self.explicit_match(path, section)
        }
    }
    fn allows_resolved(&self, resolved: &Path) -> bool {
        if self.build_resolved.as_deref() == Some(resolved)
            || self.build_script.as_deref() == Some(resolved)
        {
            return true;
        }
        for section in ["lib", "bin", "test", "example", "bench"] {
            if self
                .explicit_resolved
                .get(section)
                .is_some_and(|set| set.contains(resolved))
            {
                return true;
            }
            if section == "lib" || !self.auto.get(section).copied().unwrap_or(true) {
                continue;
            }
            if let Ok(canon) = self.dir.canonicalize()
                && let Ok(rel) = resolved.strip_prefix(&canon)
                && package_shape(rel, section)
            {
                return true;
            }
            if self.resolved_shape(resolved, section) {
                return true;
            }
        }
        false
    }
}

fn discovery_allows_cached(
    root: &Path,
    path: &Path,
    cache: &std::cell::RefCell<HashMap<PathBuf, Option<ManifestTargets>>>,
) -> bool {
    let Some(dir) = manifest_dir(root, path) else {
        return true;
    };
    if target_section(&dir, path).is_none()
        && lexical_normalize(path) != lexical_normalize(&dir.join("build.rs"))
    {
        return true;
    }
    let key = dir.clone();
    cache
        .borrow_mut()
        .entry(dir)
        .or_insert_with(|| ManifestTargets::load(&key))
        .as_ref()
        .is_none_or(|targets| targets.allows(path))
}
fn resolved_discovery_allows(
    root: &Path,
    path: &Path,
    cache: &std::cell::RefCell<HashMap<PathBuf, Option<ManifestTargets>>>,
) -> bool {
    let Some(dir) = manifest_dir(root, path) else {
        return false;
    };
    let key = dir.clone();
    cache
        .borrow_mut()
        .entry(dir)
        .or_insert_with(|| ManifestTargets::load(&key))
        .as_ref()
        .is_some_and(|targets| targets.allows_resolved(path))
}

fn logical_resolved_allows(
    root: &Path,
    path: &Path,
    resolved: &Path,
    cache: &std::cell::RefCell<HashMap<PathBuf, Option<ManifestTargets>>>,
) -> bool {
    let Some(dir) = manifest_dir(root, path) else {
        return false;
    };
    let key = dir.clone();
    cache
        .borrow_mut()
        .entry(dir)
        .or_insert_with(|| ManifestTargets::load(&key))
        .as_ref()
        .is_some_and(|targets| targets.allows_resolved(resolved))
}

fn logical_explicit_allows(
    root: &Path,
    path: &Path,
    cache: &std::cell::RefCell<HashMap<PathBuf, Option<ManifestTargets>>>,
) -> bool {
    let Some(dir) = manifest_dir(root, path) else {
        return false;
    };
    let key = dir.clone();
    cache
        .borrow_mut()
        .entry(dir)
        .or_insert_with(|| ManifestTargets::load(&key))
        .as_ref()
        .is_some_and(|targets| {
            ["lib", "bin", "test", "example", "bench"]
                .into_iter()
                .any(|section| targets.explicit_match(path, section))
        })
}

fn build_script_allows(
    root: &Path,
    path: &Path,
    cache: &std::cell::RefCell<HashMap<PathBuf, Option<ManifestTargets>>>,
) -> bool {
    let Some(dir) = manifest_dir(root, path) else {
        return false;
    };
    let key = dir.clone();
    cache
        .borrow_mut()
        .entry(dir)
        .or_insert_with(|| ManifestTargets::load(&key))
        .as_ref()
        .is_some_and(|targets| targets.is_build_script(path))
}

fn standalone_candidates(root: &Path, path: &Path) -> Vec<PathBuf> {
    let mut candidates = Vec::new();
    for dir in path.ancestors().skip(1) {
        if !dir.starts_with(root) {
            break;
        }
        for name in ["lib.rs", "main.rs"] {
            let candidate = dir.join(name);
            if candidate == path {
                return candidates;
            }
            candidates.push(candidate);
        }
        if dir.join("lib.rs").is_file() || dir.join("main.rs").is_file() {
            break;
        }
    }
    candidates
}

fn manifest_dir(root: &Path, path: &Path) -> Option<PathBuf> {
    for dir in path.ancestors().skip(1) {
        if !dir.starts_with(root) {
            break;
        }
        if dir.join("Cargo.toml").is_file() {
            return Some(dir.to_owned());
        }
    }
    None
}

pub(super) fn unwritten_discovered_target(
    root: &Path,
    queried: &Path,
    snapshot: &Snapshot,
) -> bool {
    let candidates = standalone_candidates(root, queried);
    let queried_manifest = manifest_dir(root, queried).is_some();
    let mut ancestors = Vec::new();
    if !queried_manifest {
        for dir in queried.ancestors().skip(1) {
            if !dir.starts_with(root) {
                break;
            }
            ancestors.push(dir.to_owned());
        }
    }
    let cache = std::cell::RefCell::new(HashMap::new());
    let shaped = |path: &Path| {
        if !(can_add_target(root, path) && discovery_allows_cached(root, path, &cache)
            || resolved_discovery_allows(root, path, &cache))
        {
            return false;
        }
        if queried_manifest {
            manifest_dir(root, path).is_some()
        } else {
            path.parent()
                .is_some_and(|parent| ancestors.iter().any(|dir| dir.as_path() == parent))
        }
    };
    snapshot.keys().any(|file| {
        let path = Path::new(file);
        if path == queried {
            return false;
        }
        let Some(destination) = resolve_overlay_read(path) else {
            return false;
        };
        if destination.is_file() {
            return false;
        }
        candidates
            .iter()
            .any(|candidate| candidate.as_path() == path || candidate == &destination)
            || shaped(path) && contained(root, &destination)
            || shaped(&destination)
    })
}

fn open_destination_alias(path: &Path, open: &BTreeSet<(PathBuf, PathBuf)>) -> bool {
    let Some(destination) = resolve_overlay_read(path) else {
        return false;
    };
    open.iter().any(|(dest, snapshot_path)| {
        dest == &destination
            && !dest.is_file()
            && lexical_normalize(snapshot_path) != lexical_normalize(path)
    })
}

fn logical_alias_paths(package: &Path, destination: &Path) -> Vec<PathBuf> {
    let mut candidates = vec![
        package.join("src/lib.rs"),
        package.join("src/main.rs"),
        package.join("build.rs"),
    ];
    let Some(name) = destination.file_name() else {
        return candidates;
    };
    for folder in ["src/bin", "tests", "examples", "benches"] {
        candidates.push(package.join(folder).join(name));
    }
    if let Some(stem) = destination.file_stem() {
        for folder in ["src/bin", "tests", "examples", "benches"] {
            candidates.push(package.join(folder).join(stem).join("main.rs"));
        }
    }
    candidates
}

fn check_discovery_paths(
    root: &Path,
    package: &Path,
    known: &BTreeSet<PathBuf>,
    open: &BTreeSet<(PathBuf, PathBuf)>,
) -> Result<(), CrabinaryError> {
    let incomplete = || error(-32_803, "discovered target is outside the editor scope");
    let targets = ManifestTargets::load(package);
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    let check = |path: &Path| {
        let enabled = targets.as_ref().is_none_or(|targets| targets.allows(path));
        if enabled
            && path.is_file()
            && resolve_document(path).is_some_and(|resolved| !resolved.starts_with(&canon_root))
        {
            return Err(incomplete());
        }
        if enabled && open_destination_alias(path, open) {
            return Err(incomplete());
        }
        if !known.contains(path) && path.is_file() && enabled {
            return Err(incomplete());
        }
        Ok(())
    };
    for name in ["src/lib.rs", "src/main.rs", "build.rs"] {
        check(&package.join(name))?;
    }
    for folder in ["src/bin", "tests", "examples", "benches"] {
        let dir = package.join(folder);
        if !dir.is_dir() {
            continue;
        }
        for item in std::fs::read_dir(&dir).map_err(|_| stale())? {
            let entry = item.map_err(|_| stale())?;
            if entry.file_name().as_bytes().starts_with(b".") {
                continue;
            }
            let path = entry.path();
            if path.is_dir() {
                check(&path.join("main.rs"))?;
            } else if path.extension().is_some_and(|ext| ext == "rs") {
                check(&path)?;
            }
        }
    }
    if let Some(targets) = &targets {
        for set in targets.explicit.values() {
            for path in set {
                check(path)?;
            }
        }
        if let Some(script) = &targets.build_script {
            check(script)?;
        }
    }
    for (destination, _) in open {
        for candidate in logical_alias_paths(package, destination) {
            check(&candidate)?;
        }
    }
    Ok(())
}

fn is_discovered_target(
    root: &Path,
    canon_root: &Path,
    path: &Path,
    cache: &std::cell::RefCell<HashMap<PathBuf, Option<ManifestTargets>>>,
) -> Result<bool, CrabinaryError> {
    if path.ends_with("Cargo.toml") {
        return Ok(false);
    }
    let package_build = build_script_allows(root, path, cache);
    let logical = package_build
        || (manifest_dir(root, path).is_some_and(|dir| target_section(&dir, path).is_some())
            && discovery_allows_cached(root, path, cache));
    let Some(resolved) = resolve_document(path) else {
        if logical || logical_explicit_allows(root, path, cache) {
            return Err(error(
                -32_803,
                "discovered target is outside the editor scope",
            ));
        }
        return Ok(false);
    };
    let outside = !resolved.starts_with(canon_root);
    let resolved_enabled = if outside {
        logical_resolved_allows(root, path, &resolved, cache)
    } else {
        resolved_discovery_allows(root, &resolved, cache)
    };
    if outside && (logical || resolved_enabled) {
        return Err(error(
            -32_803,
            "discovered target is outside the editor scope",
        ));
    }
    Ok(logical || resolved_enabled)
}

fn target_discovery_hash(root: &Path, snapshot: &Snapshot) -> Result<blake3::Hash, CrabinaryError> {
    let mut hash = blake3::Hasher::new();
    hash.update(configuration_hash(root, snapshot)?.as_bytes());
    let editor_paths: BTreeSet<PathBuf> = crate::execution::editor_files(root)
        .map_err(|_| stale())?
        .into_iter()
        .collect();
    let canon_root = root.canonicalize().unwrap_or_else(|_| root.to_owned());
    let cache = std::cell::RefCell::new(HashMap::new());
    let open_missing: BTreeSet<(PathBuf, PathBuf)> = snapshot
        .keys()
        .filter_map(|file| {
            let path = Path::new(file);
            let destination = resolve_overlay_read(path)?;
            if destination.is_file() {
                None
            } else {
                Some((destination, path.to_path_buf()))
            }
        })
        .collect();
    for path in &editor_paths {
        if path.ends_with("Cargo.toml") {
            hash.update(path.as_os_str().as_bytes()).update(&[0]);
            let resolved = path.canonicalize().map_err(|_| stale())?;
            if !resolved.starts_with(&canon_root) {
                return Err(stale());
            }
            check_discovery_paths(
                root,
                path.parent().ok_or_else(stale)?,
                &editor_paths,
                &open_missing,
            )?;
            hash.update(file_hash(&resolved)?.as_bytes());
        } else if is_discovered_target(root, &canon_root, path, &cache)? {
            hash.update(path.as_os_str().as_bytes()).update(&[0]);
            if let Some(resolved) = resolve_document(path) {
                hash.update(resolved.as_os_str().as_bytes()).update(&[0]);
            }
            if path.is_file() {
                hash.update(file_hash(path)?.as_bytes());
            } else {
                hash.update(&[0]);
            }
        }
    }
    let snapshot_paths: BTreeSet<PathBuf> = snapshot
        .keys()
        .map(|file| Path::new(file).to_path_buf())
        .collect();
    for path in &snapshot_paths {
        if is_discovered_target(root, &canon_root, path, &cache)? {
            hash.update(&[2]);
            hash.update(path.as_os_str().as_bytes()).update(&[0]);
            if let Some(resolved) = resolve_document(path) {
                hash.update(resolved.as_os_str().as_bytes()).update(&[0]);
            }
        }
    }
    let mut candidates = BTreeSet::new();
    for path in &snapshot_paths {
        candidates.extend(standalone_candidates(root, path));
    }
    for candidate in candidates {
        hash.update(candidate.as_os_str().as_bytes()).update(&[0]);
        if let Some(resolved) = resolve_document(&candidate)
            && !resolved.starts_with(&canon_root)
        {
            hash.update(&[3]);
            hash.update(resolved.as_os_str().as_bytes()).update(&[0]);
        } else if candidate.is_file() {
            hash.update(file_hash(&candidate)?.as_bytes());
        } else {
            hash.update(&[0]);
        }
    }
    Ok(hash.finalize())
}

fn configuration_hash(root: &Path, snapshot: &Snapshot) -> Result<blake3::Hash, CrabinaryError> {
    let mut directories = BTreeSet::from([root]);
    for file in snapshot.keys() {
        for dir in Path::new(file).ancestors().skip(1) {
            if !dir.starts_with(root) || !directories.insert(dir) {
                break;
            }
        }
    }
    let mut hash = blake3::Hasher::new();
    for dir in directories {
        for name in [
            "Cargo.toml",
            "Cargo.lock",
            ".cargo/config",
            ".cargo/config.toml",
        ] {
            let path = dir.join(name);
            if path.try_exists().map_err(|_| stale())? {
                let resolved = path.canonicalize().map_err(|_| stale())?;
                hash.update(path.as_os_str().as_bytes())
                    .update(&[0])
                    .update(resolved.as_os_str().as_bytes())
                    .update(&[0])
                    .update(file_hash(&resolved)?.as_bytes());
            }
        }
    }
    Ok(hash.finalize())
}

fn file_hash(path: &Path) -> Result<SnapshotHash, CrabinaryError> {
    if !path.is_file() {
        return Err(stale());
    }
    let file = std::fs::File::open(path).map_err(|_| stale())?;
    let mut hash = blake3::Hasher::new();
    hash.update_reader(file).map_err(|_| stale())?;
    Ok(SnapshotHash::from_bytes(*hash.finalize().as_bytes()))
}

pub(super) fn actions(
    job: &Job,
    destinations: &Destinations,
    suggestions: Vec<(String, Vec<WorkspaceTextEdit>)>,
) -> Result<Value, CrabinaryError> {
    let Operation::CodeActions(start, end) = job.op else {
        return Err(invalid());
    };
    let mut values = Vec::with_capacity(suggestions.len());
    for (title, mut edits) in suggestions {
        if !edits
            .iter()
            .any(|edit| edit.file == job.path && edit.byte_start <= end && start <= edit.byte_end)
        {
            continue;
        }
        if !destinations.permits(&edits, None) {
            return Err(error(-32_803, "cannot protect the requested edits"));
        }
        let change = workspace_edit(Path::new(&job.settings.root), &job.snapshot, &mut edits)?;
        values.push(json!({"title":title,"kind":"quickfix","edit":change}));
    }
    Ok(json!(values))
}

pub(super) fn rename(
    root: &Path,
    snapshot: &Snapshot,
    current: &Snapshot,
    mut payload: RenamePayload,
) -> Result<Value, CrabinaryError> {
    if payload.refusal_reason.is_some() || payload.edits.is_empty() {
        return Err(error(
            -32_803,
            "rename is ambiguous or would change name resolution",
        ));
    }
    if !Arc::ptr_eq(snapshot, current) || current.values().any(|doc| !doc.synced) {
        return Err(stale());
    }
    if payload
        .edits
        .iter()
        .any(|edit| edit.byte_start == edit.byte_end)
    {
        return Err(stale());
    }
    workspace_edit(root, current, &mut payload.edits)
}

fn workspace_edit(
    root: &Path,
    current: &Snapshot,
    changes: &mut [WorkspaceTextEdit],
) -> Result<Value, CrabinaryError> {
    changes.sort_unstable_by(|a, b| (&a.file, a.byte_start).cmp(&(&b.file, b.byte_start)));
    let mut documents = Vec::new();
    let mut closed = Vec::new();
    for group in changes.chunk_by(|a, b| a.file == b.file) {
        let file = &group[0].file;
        if !contained(root, Path::new(file)) {
            return Err(stale());
        }
        let source;
        let index;
        let (map, text, version, hash) = if let Some(doc) = current.get(file) {
            (
                &*doc.index,
                doc.overlay.text(),
                Some(doc.overlay.version()),
                doc.overlay.overlay_hash(),
            )
        } else {
            source = closed_source(root, file)?;
            index = build_line_index(&source)?;
            let hash = SnapshotHash::hash_bytes(source.as_bytes());
            closed.push((file, hash));
            (&index, source.as_str(), None, hash)
        };
        let mut edits = Vec::with_capacity(group.len());
        let mut last_end = 0;
        let mut last_start = None;
        for edit in group {
            if edit.expected_file_hash != Some(hash)
                || edit.byte_start < last_end
                || last_start == Some(edit.byte_start)
                || edit.byte_start > edit.byte_end
            {
                return Err(stale());
            }
            let range = range(map, text, edit.byte_start, edit.byte_end)?;
            edits.push(json!({"range":range,"newText":edit.new_text}));
            last_start = Some(edit.byte_start);
            last_end = edit.byte_end;
        }
        documents.push(json!({"textDocument":{"uri":uri(file),"version":version},"edits":edits}));
    }
    let result = json!({"documentChanges":documents});
    for (file, expected) in closed {
        if SnapshotHash::hash_bytes(closed_source(root, file)?.as_bytes()) != expected {
            return Err(stale());
        }
    }
    Ok(result)
}
