//! Syntax (`rustc_parse`/`rustc_ast`) and semantic (`rustc_interface`) overlay workers.

use std::collections::hash_map::Entry;
use std::collections::{BTreeMap, HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crabinary_engine::adapter::{
    AdapterResponse, InspectOverlayRequest, OverlayQuery, SavedDisk, SnapshotHash,
};
use crabinary_engine::error::CrabinaryError;
use rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use rustc_span::edition::Edition;

use self::semantic::SemanticIndex;

mod semantic;
mod syntax;

const MAX_OVERLAY_BYTES: usize = 16 * 1024 * 1024;
const MAX_AST_DEPTH: usize = 128;
const MAX_WARM_CACHE_ENTRIES: usize = 16;

#[derive(Clone)]
enum OverlayContent {
    Available(Arc<str>),
    ByteLimit,
    DepthLimit,
    Closed,
}

#[derive(Default)]
struct DocumentSpellings {
    aliases: HashSet<Box<str>>,
    normalized: bool,
}

enum DestinationPin {
    Unobserved,
    Observed(Option<PathBuf>),
}

struct SyncedOverlay {
    spellings: DocumentSpellings,
    generation: u64,
    version: i32,
    digest: SnapshotHash,
    destination: DestinationPin,
    content: OverlayContent,
}

enum SessionSnapshot {
    Available {
        texts: HashMap<PathBuf, Arc<str>>,
        spellings: BTreeMap<PathBuf, PathBuf>,
    },
    Limited,
    Ambiguous,
}
#[derive(Clone, PartialEq, Eq, Hash)]
struct WarmCacheKey {
    local_document: Option<PathBuf>,
    session_id: u64,
    base: SavedDisk,
    config_id: SnapshotHash,
    composite_overlay_hash: SnapshotHash,
    overlay_spellings: Arc<BTreeMap<PathBuf, PathBuf>>,
    crate_root: PathBuf,
    trusted: bool,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum AnalysisOutput {
    Standard,
    Inputs,
    Actions,
}

#[derive(Clone, Copy)]
struct AnalysisOptions<'a> {
    edition: Edition,
    explicit_root: Option<&'a str>,
    output: AnalysisOutput,
}

struct SemanticQuery<'a> {
    request: &'a InspectOverlayRequest<'a>,
    key: &'a WarmCacheKey,
    workspace: &'a Path,
    document: &'a Path,
    edition: Edition,
    output: AnalysisOutput,
}

struct WarmSemanticEntry {
    key: WarmCacheKey,
    index: SemanticIndex,
}

#[derive(Default)]
struct SessionOverlays {
    workspace: Option<PathBuf>,
    documents: HashMap<PathBuf, SyncedOverlay>,
}

#[derive(Clone, Copy)]
enum DocumentLookup<'a> {
    Sync,
    Close,
    Inspect(&'a Path),
}

impl SessionOverlays {
    fn record_revision<'a>(
        entry: Entry<'a, PathBuf, SyncedOverlay>,
        (generation, version): (u64, i32),
        (digest, text): (SnapshotHash, &str),
    ) -> Result<(&'a mut SyncedOverlay, bool), CrabinaryError> {
        let revision = |spellings| SyncedOverlay {
            spellings,
            generation,
            version,
            digest,
            destination: DestinationPin::Unobserved,
            content: if text.len() > MAX_OVERLAY_BYTES {
                OverlayContent::ByteLimit
            } else if exceeds_depth(text) {
                OverlayContent::DepthLimit
            } else {
                OverlayContent::Available(Arc::from(text))
            },
        };
        let previous = match entry {
            Entry::Vacant(entry) => {
                return Ok((entry.insert(revision(DocumentSpellings::default())), true));
            }
            Entry::Occupied(entry) => entry.into_mut(),
        };
        let prior = (previous.generation, previous.version);
        if (generation, version) < prior
            || generation == previous.generation
                && matches!(previous.content, OverlayContent::Closed)
            || (generation, version) == prior && digest != previous.digest
        {
            return Err(invalid_overlay("stale or conflicting overlay revision"));
        }
        if (generation, version) == prior {
            return Ok((previous, false));
        }
        let spellings = if generation == previous.generation {
            std::mem::take(&mut previous.spellings)
        } else {
            DocumentSpellings::default()
        };
        *previous = revision(spellings);
        Ok((previous, true))
    }

    fn destinations_current(&self, ws_root: &Path) -> bool {
        self.documents.iter().all(|(key, doc)| {
            matches!(doc.content, OverlayContent::Closed)
                || match &doc.destination {
                    DestinationPin::Observed(pin) => {
                        *pin == semantic::workspace_destination(
                            ws_root,
                            &document_spelling(ws_root, key),
                        )
                    }
                    DestinationPin::Unobserved => false,
                }
        })
    }

    fn rename_paths_match(&self, query: &SemanticQuery<'_>, explicit_root: Option<&str>) -> bool {
        let workspace = query.workspace;
        let Ok(physical_root) = workspace.canonicalize() else {
            return false;
        };
        let root = Path::new(query.request.workspace_root);
        if root
            .components()
            .any(|c| c == std::path::Component::ParentDir)
            && !root.canonicalize().is_ok_and(|path| path == physical_root)
        {
            return false;
        }
        let bound = |spelling: &Path, destination: &Path| {
            destination.starts_with(workspace)
                && same_destination(&workspace.join(spelling), destination, &physical_root)
        };
        let requested = Path::new(query.request.document_path);
        if !bound(requested, query.document)
            || explicit_root.is_some_and(|raw| {
                !bound(Path::new(raw), &normalize_lexically(&query.key.crate_root))
            })
        {
            return false;
        }
        self.documents.iter().all(|(key, doc)| {
            let mut destination = None;
            doc.spellings.aliases.iter().all(|spelling| {
                spelling.as_ref() == query.request.document_path
                    || bound(
                        Path::new(spelling.as_ref()),
                        destination
                            .get_or_insert_with(|| normalize_lexically(&workspace.join(key))),
                    )
            })
        })
    }

    fn document_key(
        &self,
        mut path: PathBuf,
        lookup: DocumentLookup<'_>,
    ) -> Result<PathBuf, CrabinaryError> {
        let workspace = match lookup {
            DocumentLookup::Inspect(root) => Some(root),
            DocumentLookup::Sync | DocumentLookup::Close => self.workspace.as_deref(),
        };
        if let (None, Some(root)) = (&self.workspace, workspace) {
            let mut expanded = HashSet::new();
            for known in self.documents.keys().filter(|key| key.starts_with("..")) {
                let resolved = normalize_lexically(&root.join(known));
                if resolved
                    .strip_prefix(root)
                    .is_ok_and(|relative| self.documents.contains_key(relative))
                    || !expanded.insert(resolved)
                {
                    return Err(invalid_overlay("ambiguous document path"));
                }
            }
        }
        if self.documents.contains_key(&path) {
            return Ok(path);
        }
        let Some(root) = workspace else {
            if self
                .documents
                .keys()
                .any(|known| unresolved_alias(known, &path, &lookup))
            {
                return Err(invalid_overlay("document alias requires a workspace root"));
            }
            return Ok(path);
        };
        if path.is_relative() {
            path = normalize_lexically(&root.join(path));
            if self.documents.contains_key(&path) {
                return Ok(path);
            }
        }
        if let Ok(relative) = path.strip_prefix(root)
            && self.documents.contains_key(relative)
        {
            return Ok(relative.to_path_buf());
        }
        if let Some(relative) = self
            .documents
            .keys()
            .find(|known| known.starts_with("..") && normalize_lexically(&root.join(known)) == path)
        {
            return Ok(relative.clone());
        }
        Ok(path)
    }
}

fn pin_unobserved_destinations(documents: &mut HashMap<PathBuf, SyncedOverlay>, ws_root: &Path) {
    for (key, doc) in documents {
        if matches!(&doc.destination, DestinationPin::Unobserved) {
            doc.destination = DestinationPin::Observed(semantic::workspace_destination(
                ws_root,
                &document_spelling(ws_root, key),
            ));
        }
    }
}

fn same_destination(mut spelling: &Path, mut destination: &Path, root: &Path) -> bool {
    let mut missing = false;
    while destination
        .symlink_metadata()
        .is_err_and(|err| err.kind() == std::io::ErrorKind::NotFound)
    {
        if spelling.file_name() != destination.file_name() {
            return false;
        }
        let (Some(parent), Some(target)) = (spelling.parent(), destination.parent()) else {
            return false;
        };
        spelling = parent;
        destination = target;
        missing = true;
    }
    let Ok(target) = destination.canonicalize() else {
        return false;
    };
    let valid_kind = if missing {
        target.is_dir()
    } else {
        target.is_file()
    };
    valid_kind
        && target.starts_with(root)
        && (spelling.as_os_str() == destination.as_os_str()
            || spelling.canonicalize().is_ok_and(|actual| actual == target))
}

fn split_parents(mut path: &Path) -> (usize, &Path) {
    let mut parents = 0;
    while let Ok(tail) = path.strip_prefix("..") {
        parents += 1;
        path = tail;
    }
    (parents, path)
}

fn unresolved_alias(left: &Path, right: &Path, lookup: &DocumentLookup<'_>) -> bool {
    match (left.is_absolute(), right.is_absolute()) {
        (true, false) => left.ends_with(split_parents(right).1),
        (false, true) => right.ends_with(split_parents(left).1),
        (false, false) if matches!(lookup, DocumentLookup::Close) => {
            let (left_up, left_tail) = split_parents(left);
            let (right_up, right_tail) = split_parents(right);
            let (higher, lower) = if left_up > right_up {
                (left_tail, right_tail)
            } else {
                (right_tail, left_tail)
            };
            higher.ends_with(lower)
                && higher.components().count() - lower.components().count()
                    <= left_up.abs_diff(right_up)
        }
        _ => false,
    }
}

/// Long-lived overlay state and warm semantic index held by `--ipc` and `--worker` sessions.
/// The first admitted inspection fixes the root for that session's workspace-relative paths.
#[derive(Default)]
pub struct OverlaySessionState {
    overlays: HashMap<u64, SessionOverlays>,
    warm_cache: Vec<WarmSemanticEntry>,
}

impl OverlaySessionState {
    /// Accepts only well-formed, monotonically ordered edits or exact retransmissions.
    ///
    /// # Errors
    /// Rejects corrupt digests, stale versions, unresolved aliases, closed generations and oversized buffers.
    /// A valid over-limit revision still supersedes previous text without retaining the buffer.
    pub fn sync_overlay(
        &mut self,
        session_id: u64,
        (generation, version): (u64, i32),
        digest: SnapshotHash,
        path: &str,
        text: &str,
    ) -> Result<AdapterResponse, CrabinaryError> {
        let content = self.record_overlay(
            (session_id, path),
            (generation, version),
            (digest, text),
            None,
        )?;
        if matches!(content, OverlayContent::ByteLimit) {
            return Err(invalid_overlay("document exceeds byte limit"));
        }
        Ok(AdapterResponse::OverlaySynced {
            session_id,
            document_generation: generation,
        })
    }

    fn record_overlay(
        &mut self,
        (session_id, raw): (u64, &str),
        (generation, version): (u64, i32),
        (digest, text): (SnapshotHash, &str),
        workspace: Option<&Path>,
    ) -> Result<OverlayContent, CrabinaryError> {
        let spelling = Path::new(raw);
        let path = normalize_lexically(spelling);
        let normalized = spelling.as_os_str() == path.as_os_str() && !path.starts_with("..");
        if path.as_os_str().is_empty()
            || generation == 0
            || SnapshotHash::hash_bytes(text.as_bytes()) != digest
        {
            return Err(invalid_overlay("invalid document identity or digest"));
        }
        let session = self.overlays.entry(session_id).or_default();
        if let (Some(bound), Some(root)) = (&session.workspace, workspace)
            && bound != root
        {
            return Err(invalid_overlay(
                "overlay session belongs to a different workspace",
            ));
        }
        let lookup = workspace.map_or(DocumentLookup::Sync, DocumentLookup::Inspect);
        let key = session.document_key(path, lookup)?;
        let observed = workspace
            .or(session.workspace.as_deref())
            .map(|root| semantic::workspace_destination(root, &document_spelling(root, &key)));
        let (current, changed) = SessionOverlays::record_revision(
            session.documents.entry(key),
            (generation, version),
            (digest, text),
        )?;
        if normalized {
            current.spellings.normalized = true;
        } else if !current.spellings.aliases.contains(raw) {
            current.spellings.aliases.insert(raw.into());
        }
        let bound = session.workspace.is_none() && workspace.is_some();
        if session.workspace.is_none() {
            session.workspace = workspace.map(Path::to_path_buf);
        }
        if (changed || matches!(&current.destination, DestinationPin::Unobserved))
            && let Some(destination) = observed
        {
            current.destination = DestinationPin::Observed(destination);
        }
        let content = current.content.clone();
        if !matches!(&content, OverlayContent::Available(_)) {
            self.warm_cache
                .retain(|entry| entry.key.session_id != session_id);
        }
        if bound && let Some(root) = workspace {
            pin_unobserved_destinations(&mut session.documents, root);
        }
        Ok(content)
    }

    /// Evicts a closed document overlay and restores saved-disk visibility.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::InvalidInput`] for an empty path or an unresolved alias.
    pub fn close_overlay(
        &mut self,
        session_id: u64,
        document_path: &str,
    ) -> Result<AdapterResponse, CrabinaryError> {
        let path = normalize_lexically(Path::new(document_path));
        if path.as_os_str().is_empty() {
            return Err(invalid_overlay("document_path cannot be empty"));
        }
        if let Some(session) = self.overlays.get_mut(&session_id) {
            let key = session.document_key(path, DocumentLookup::Close)?;
            if let Some(previous) = session.documents.get_mut(&key) {
                previous.spellings = DocumentSpellings::default();
                previous.content = OverlayContent::Closed;
            }
        }
        self.warm_cache
            .retain(|entry| entry.key.session_id != session_id);
        Ok(AdapterResponse::OverlaySynced {
            session_id,
            document_generation: 0,
        })
    }

    /// Answers a syntax or semantic [`InspectOverlayRequest`] over synced overlays and disk externs.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::InvalidInput`] or wire encoding errors when parameters fail.
    pub fn inspect_overlay(
        &mut self,
        req: &InspectOverlayRequest<'_>,
    ) -> Result<AdapterResponse, CrabinaryError> {
        let options = validate_query(req)?;
        let root = if req.workspace_root.is_empty() {
            "."
        } else {
            req.workspace_root
        };
        let workspace = normalize_lexically(
            &std::path::absolute(root)
                .map_err(|_| invalid_overlay("cannot resolve workspace root"))?,
        );
        let content = self.record_overlay(
            (req.session_id, req.document_path),
            (req.document_generation, req.document_version),
            (req.overlay_hash, req.document_text),
            Some(&workspace),
        )?;
        if !matches!(content, OverlayContent::Available(_)) {
            return unavailable_result(req);
        }
        let norm_doc = normalize_overlay_path(Some(&workspace), req.document_path);
        if is_syntax_only_query(&req.query) {
            syntax::inspect_syntax_query(req, &norm_doc, options.edition)
        } else {
            self.inspect_semantic_query(req, &workspace, &norm_doc, options)
        }
    }

    fn inspect_semantic_query(
        &mut self,
        req: &InspectOverlayRequest<'_>,
        ws_root: &Path,
        norm_doc: &Path,
        options: AnalysisOptions<'_>,
    ) -> Result<AdapterResponse, CrabinaryError> {
        let crate_root = options.explicit_root.map_or_else(
            || infer_crate_root(ws_root, norm_doc, req.document_path),
            |raw| ws_root.join(raw),
        );
        let (session_overlays, overlay_spellings) =
            match self.collect_session_overlays(req.session_id, ws_root, &crate_root)? {
                SessionSnapshot::Available { texts, spellings } => (texts, spellings),
                SessionSnapshot::Ambiguous if matches!(req.query, OverlayQuery::Rename { .. }) => {
                    return stale_rename(req);
                }
                SessionSnapshot::Limited | SessionSnapshot::Ambiguous => {
                    return unavailable_result(req);
                }
            };
        let config_id = hash_rustc_args(req.rustc_args);
        let composite_hash = hash_session_overlays(&session_overlays);

        let local_document = match req.query {
            OverlayQuery::SemanticDiagnostics
            | OverlayQuery::References { .. }
            | OverlayQuery::Rename { .. } => None,
            _ => Some(norm_doc.to_path_buf()),
        };
        let cache_key = WarmCacheKey {
            local_document,
            session_id: req.session_id,
            base: req.base,
            config_id,
            composite_overlay_hash: composite_hash,
            overlay_spellings: Arc::new(overlay_spellings),
            crate_root,
            trusted: req.trusted,
        };

        let query = SemanticQuery {
            request: req,
            key: &cache_key,
            workspace: ws_root,
            document: norm_doc,
            output: options.output,
            edition: options.edition,
        };
        let paths_match = || {
            !matches!(req.query, OverlayQuery::Rename { .. })
                || self.overlays.get(&req.session_id).is_some_and(|session| {
                    session.rename_paths_match(&query, options.explicit_root)
                })
        };
        if !paths_match() {
            return stale_rename(req);
        }
        let cacheable = options.output != AnalysisOutput::Actions
            && !req
                .rustc_args
                .iter()
                .any(|arg| arg.starts_with("--extern") || arg.starts_with("-L"));
        if cacheable && let Some(pos) = self.warm_cache.iter().position(|e| e.key == cache_key) {
            let entry = self.warm_cache.remove(pos);
            if entry.index.current(&session_overlays) {
                let result =
                    self.answer_with_guards(&query, options, &entry.index, &session_overlays);
                self.warm_cache.push(entry);
                return result;
            }
            if matches!(req.query, OverlayQuery::Rename { .. }) {
                return stale_rename(req);
            }
        }

        let session_overlays = Arc::new(session_overlays);
        let Some(index) = semantic::build_semantic_index(&query, Arc::clone(&session_overlays))
        else {
            return if matches!(req.query, OverlayQuery::Rename { .. }) {
                stale_rename(req)
            } else {
                unavailable_result(req)
            };
        };
        let result = self.answer_with_guards(&query, options, &index, &session_overlays);
        if cacheable && index.cacheable() {
            if self.warm_cache.len() >= MAX_WARM_CACHE_ENTRIES {
                self.warm_cache.remove(0);
            }
            self.warm_cache.push(WarmSemanticEntry {
                key: cache_key,
                index,
            });
        }
        result
    }

    fn answer_with_guards(
        &self,
        query: &SemanticQuery<'_>,
        options: AnalysisOptions<'_>,
        index: &SemanticIndex,
        overlays: &HashMap<PathBuf, Arc<str>>,
    ) -> Result<AdapterResponse, CrabinaryError> {
        let req = query.request;
        let rename = matches!(req.query, OverlayQuery::Rename { .. });
        let refusal = || {
            if rename {
                stale_rename(req)
            } else {
                unavailable_result(req)
            }
        };
        let destinations_ok = self
            .overlays
            .get(&req.session_id)
            .is_some_and(|session| session.destinations_current(query.workspace));
        if (rename || !index.sources_verified()) && !destinations_ok {
            return refusal();
        }
        let mut response = index.answer(query, overlays)?;
        let paths_match = !rename
            || self
                .overlays
                .get(&req.session_id)
                .is_some_and(|session| session.rename_paths_match(query, options.explicit_root));
        if !paths_match || rename && !index.destinations_current() {
            return refusal();
        }
        if options.output != AnalysisOutput::Standard
            && let AdapterResponse::OverlayResult { payload, .. } = &mut response
        {
            *payload = index.with_compiler_inputs(payload)?;
        }
        Ok(response)
    }

    fn collect_session_overlays(
        &self,
        session_id: u64,
        ws_root: &Path,
        crate_root: &Path,
    ) -> Result<SessionSnapshot, CrabinaryError> {
        let mut out = HashMap::new();
        let mut spellings = BTreeMap::new();
        for (path, doc) in self
            .overlays
            .get(&session_id)
            .into_iter()
            .flat_map(|session| &session.documents)
        {
            let text = match &doc.content {
                OverlayContent::Closed => continue,
                OverlayContent::ByteLimit | OverlayContent::DepthLimit => {
                    return Ok(SessionSnapshot::Limited);
                }
                OverlayContent::Available(text) => text,
            };
            let norm = document_spelling(ws_root, path);
            if let Some(first) = doc.spellings.aliases.iter().min() {
                let opened = ws_root.join(first.as_ref());
                if (doc.spellings.normalized && !semantic::same_overlay_entry(&norm, &opened))
                    || doc.spellings.aliases.iter().any(|other| {
                        other != first
                            && !semantic::same_overlay_entry(&ws_root.join(other.as_ref()), &opened)
                    })
                {
                    return Ok(SessionSnapshot::Ambiguous);
                }
                if opened != norm && !doc.spellings.normalized {
                    spellings.insert(norm.clone(), opened);
                }
            }
            if out.insert(norm, Arc::clone(text)).is_some() {
                return Err(invalid_overlay("ambiguous document path"));
            }
        }
        let root_key = normalize_lexically(crate_root);
        if out.contains_key(&root_key)
            && !semantic::same_overlay_entry(
                crate_root,
                spellings.get(&root_key).unwrap_or(&root_key),
            )
        {
            return Ok(SessionSnapshot::Ambiguous);
        }
        Ok(SessionSnapshot::Available {
            texts: out,
            spellings,
        })
    }
}

fn stale_rename(req: &InspectOverlayRequest<'_>) -> Result<AdapterResponse, CrabinaryError> {
    Ok(AdapterResponse::OverlayResult {
        request_id: req.request_id,
        document_generation: req.document_generation,
        complete: false,
        diagnostics: Vec::new(),
        payload: crabinary_engine::adapter::RenamePayload {
            refusal_reason: Some("analysis inputs changed; retry the rename".to_owned()),
            edits: Vec::new(),
        }
        .to_payload_bytes()?,
    })
}

fn unavailable_result(req: &InspectOverlayRequest<'_>) -> Result<AdapterResponse, CrabinaryError> {
    let payload = match req.query {
        OverlayQuery::References { .. } => {
            return Err(invalid_overlay(
                "reference search is incomplete; retry after refreshing analysis",
            ));
        }
        OverlayQuery::Rename { .. } => crabinary_engine::adapter::RenamePayload {
            refusal_reason: Some("an open document exceeds the analysis limits".to_owned()),
            edits: Vec::new(),
        }
        .to_payload_bytes()?,
        _ => Vec::new(),
    };
    Ok(AdapterResponse::OverlayResult {
        request_id: req.request_id,
        document_generation: req.document_generation,
        complete: false,
        diagnostics: Vec::new(),
        payload,
    })
}

fn invalid_overlay(detail: &str) -> CrabinaryError {
    CrabinaryError::InvalidInput {
        context: "overlay worker",
        detail: detail.to_owned(),
    }
}

fn exceeds_depth(text: &str) -> bool {
    let mut depth = 0usize;
    for token in tokenize(text, FrontmatterAllowed::No) {
        match token.kind {
            TokenKind::OpenBrace | TokenKind::OpenBracket | TokenKind::OpenParen => depth += 1,
            TokenKind::CloseBrace | TokenKind::CloseBracket | TokenKind::CloseParen => {
                depth = depth.saturating_sub(1);
            }
            _ => continue,
        }
        if depth > MAX_AST_DEPTH {
            return true;
        }
    }
    false
}

fn valid_target_name(name: &str) -> bool {
    name != "help"
        && !has_extension_ci(name, "rs")
        && name
            .split(['-', '_', '.'])
            .all(|part| !part.is_empty() && part.bytes().all(|byte| byte.is_ascii_alphanumeric()))
}

fn valid_semantic_codegen(option: &str) -> bool {
    let Some((name, value)) = option.split_once('=') else {
        return false;
    };
    match name {
        "debug-assertions" | "overflow-checks" => matches!(
            value,
            "true" | "false" | "yes" | "no" | "on" | "off" | "y" | "n"
        ),
        "opt-level" | "opt_level" => matches!(value, "0" | "1" | "2" | "3" | "s" | "z"),
        "panic" => matches!(value, "abort" | "unwind"),
        "code-model" => matches!(value, "tiny" | "small" | "kernel" | "medium" | "large"),
        "relocation-model" => matches!(
            value,
            "static" | "pic" | "pie" | "dynamic-no-pic" | "ropi" | "rwpi" | "ropi-rwpi"
        ),
        "target-cpu" => valid_target_name(value),
        "target-feature" => value.split(',').all(|feature| {
            feature
                .strip_prefix(['+', '-'])
                .is_some_and(valid_target_name)
        }),
        _ => false,
    }
}

fn valid_lint(name: &str) -> bool {
    name != "help"
        && name.split("::").all(|part| {
            part.starts_with(|ch: char| ch.is_ascii_alphabetic() || ch == '_')
                && part
                    .bytes()
                    .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'_' | b'-'))
        })
}

fn worker_environment_matches(pair: &str) -> bool {
    let Some((name, digest)) = pair.split_once('=') else {
        return false;
    };
    !name.is_empty()
        && !name.contains('\0')
        && digest.len() == 64
        && std::env::var_os(name)
            .is_some_and(|value| blake3::hash(value.as_encoded_bytes()).to_hex().as_str() == digest)
}

fn valid_overlay_arg(key: &str, value: &str, trusted: bool) -> bool {
    match key {
        "-C" => valid_semantic_codegen(value),
        "--allow" | "--warn" | "--deny" | "--forbid" | "--force-warn" => valid_lint(value),
        "--cap-lints" => matches!(value, "allow" | "warn" | "deny" | "forbid"),
        "--edition" => matches!(value, "2015" | "2018" | "2021" | "2024"),
        "--crate-type" => matches!(value, "lib" | "rlib" | "bin"),
        "--crate-name" | "--cfg" | "--check-cfg" => !value.is_empty() && !value.starts_with('-'),
        "--extern" if trusted => value.split_once('=').is_some_and(|(_, path)| {
            Path::new(path).is_absolute() && has_extension_ci(path, "rmeta")
        }),
        "-L" if trusted => value
            .strip_prefix("dependency=")
            .is_some_and(|path| Path::new(path).is_absolute()),
        _ => false,
    }
}

fn validate_query<'a>(
    req: &InspectOverlayRequest<'a>,
) -> Result<AnalysisOptions<'a>, CrabinaryError> {
    let valid = |offset: u32| req.document_text.is_char_boundary(offset as usize);
    let offsets_valid = match req.query {
        OverlayQuery::Hover { byte_offset }
        | OverlayQuery::Definition { byte_offset }
        | OverlayQuery::References { byte_offset }
        | OverlayQuery::Rename { byte_offset, .. }
        | OverlayQuery::Completion { byte_offset }
        | OverlayQuery::SignatureHelp { byte_offset } => valid(byte_offset),
        OverlayQuery::SelectionRanges { byte_offsets } => byte_offsets.iter().all(valid),
        _ => true,
    };
    if !offsets_valid {
        return Err(invalid_overlay("offset is not a UTF-8 boundary"));
    }
    let mut args = req.rustc_args.iter();
    let mut explicit_root = None;
    let mut edition = None;
    let mut inputs = false;
    let mut actions = false;
    while let Some(arg) = args.next() {
        match arg {
            "--test" => continue,
            "--crabinary-inputs" if !inputs && !is_syntax_only_query(&req.query) => {
                inputs = true;
                continue;
            }
            "--crabinary-actions"
                if !actions && req.trusted && req.query == OverlayQuery::SemanticDiagnostics =>
            {
                actions = true;
                continue;
            }
            _ => {}
        }
        if let Some(pair) = arg.strip_prefix("--crabinary-env=") {
            if !req.trusted || !worker_environment_matches(pair) {
                return Err(invalid_overlay(
                    "compiler environment does not match the target",
                ));
            }
            continue;
        }
        if !arg.starts_with(['-', '@']) && has_extension_ci(arg, "rs") && explicit_root.is_none() {
            explicit_root = Some(arg);
            continue;
        }
        let (key, value) = if let Some(option) = arg.strip_prefix("-C") {
            ("-C", option)
        } else if let Some(path) = arg.strip_prefix("-Ldependency=") {
            if req.trusted && Path::new(path).is_absolute() {
                continue;
            }
            return Err(invalid_overlay("unapproved dependency path"));
        } else if let Some(pair) = arg.split_once('=') {
            pair
        } else {
            (
                arg,
                args.next()
                    .ok_or_else(|| invalid_overlay("missing analysis option value"))?,
            )
        };
        if !valid_overlay_arg(key, value, req.trusted) {
            return Err(invalid_overlay("unapproved analysis option"));
        }
        if key == "--edition" {
            let requested = value
                .parse()
                .map_err(|()| invalid_overlay("invalid Rust edition"))?;
            if edition.replace(requested).is_some() {
                return Err(invalid_overlay("duplicate Rust edition"));
            }
        }
    }
    Ok(AnalysisOptions {
        output: match (inputs, actions) {
            (false, false) => AnalysisOutput::Standard,
            (true, false) => AnalysisOutput::Inputs,
            (true, true) => AnalysisOutput::Actions,
            (false, true) => return Err(invalid_overlay("actions require compiler inputs")),
        },
        edition: edition.unwrap_or(Edition::Edition2024),
        explicit_root,
    })
}

/// Returns `true` when `query` can be served by the syntax worker alone.
#[must_use]
pub const fn is_syntax_only_query(query: &OverlayQuery<'_>) -> bool {
    matches!(
        query,
        OverlayQuery::SyntaxDiagnostics
            | OverlayQuery::DocumentSymbols
            | OverlayQuery::FoldingRanges
            | OverlayQuery::SelectionRanges { .. }
    )
}

fn document_spelling(ws_root: &Path, key: &Path) -> PathBuf {
    if key.is_absolute() {
        key.to_path_buf()
    } else {
        normalize_lexically(&ws_root.join(key))
    }
}

fn normalize_overlay_path(ws_root: Option<&Path>, raw: &str) -> PathBuf {
    let path = Path::new(raw);
    if let Some(root) = ws_root
        && path.is_relative()
    {
        return normalize_lexically(&root.join(path));
    }
    normalize_lexically(path)
}

fn normalize_lexically(path: &Path) -> PathBuf {
    let mut out = PathBuf::new();
    for comp in path.components() {
        match comp {
            std::path::Component::CurDir => {}
            std::path::Component::ParentDir => {
                if out.file_name().is_some() {
                    out.pop();
                } else if !out.has_root() {
                    out.push(comp);
                }
            }
            other => out.push(other),
        }
    }
    out
}

fn infer_crate_root(ws_root: &Path, norm_doc: &Path, raw_doc: &str) -> PathBuf {
    let src_lib = ws_root.join("src/lib.rs");
    let src_main = ws_root.join("src/main.rs");
    if norm_doc != src_main && norm_doc != src_lib {
        if src_lib.is_file() {
            return src_lib;
        }
        if src_main.is_file() {
            return src_main;
        }
    }
    ws_root.join(raw_doc)
}

fn hash_rustc_args(args: crabinary_engine::wire::StrListView<'_>) -> SnapshotHash {
    let mut hasher = blake3::Hasher::new();
    for arg in args.iter() {
        hasher.update(&(arg.len() as u64).to_le_bytes());
        hasher.update(arg.as_bytes());
    }
    SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
}

fn hash_session_overlays(overlays: &HashMap<PathBuf, Arc<str>>) -> SnapshotHash {
    let mut entries: Vec<_> = overlays
        .iter()
        .map(|(p, t)| {
            (
                p.display().to_string(),
                SnapshotHash::hash_bytes(t.as_bytes()),
            )
        })
        .collect();
    entries.sort_by(|a, b| a.0.cmp(&b.0));
    let mut hasher = blake3::Hasher::new();
    for (path, digest) in entries {
        hasher.update(&(path.len() as u64).to_le_bytes());
        hasher.update(path.as_bytes());
        hasher.update(digest.as_bytes());
    }
    SnapshotHash::from_bytes(*hasher.finalize().as_bytes())
}

fn has_extension_ci(value: &str, ext: &str) -> bool {
    Path::new(value)
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| e.eq_ignore_ascii_case(ext))
}

#[test]
fn pinned_workspace_binding_rejects_aliases_of_closed_documents() -> Result<(), CrabinaryError> {
    let text = "struct Live;";
    let digest = SnapshotHash::hash_bytes(text.as_bytes());
    let request = InspectOverlayRequest {
        request_id: 1,
        session_id: 9,
        document_generation: 1,
        base: crate::tests::saved_disk(10),
        overlay_hash: digest,
        workspace_root: "/project",
        document_path: "../project/lib.rs",
        document_version: 1,
        document_text: text,
        trusted: false,
        rustc_args: crate::tests::empty_str_list(),
        query: OverlayQuery::SyntaxDiagnostics,
    };
    for closed in ["lib.rs", "../../project/lib.rs"] {
        let mut state = OverlaySessionState::default();
        state.sync_overlay(9, (1, 1), digest, request.document_path, text)?;
        state.sync_overlay(9, (2, 1), digest, closed, text)?;
        state.close_overlay(9, closed)?;
        assert!(matches!(
            state.inspect_overlay(&request),
            Err(CrabinaryError::InvalidInput { .. })
        ));
        assert!(matches!(
            state.inspect_overlay(&InspectOverlayRequest {
                workspace_root: "/elsewhere/nested",
                ..request
            })?,
            AdapterResponse::OverlayResult { complete: true, .. }
        ));
    }
    Ok(())
}

#[cfg(test)]
mod tests;
