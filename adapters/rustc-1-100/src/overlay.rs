//! Syntax (`rustc_parse`/`rustc_ast`) and semantic (`rustc_interface`) overlay workers.

use std::collections::HashMap;
use std::collections::hash_map::Entry;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crabinary::adapter::{
    AdapterResponse, InspectOverlayRequest, OverlayQuery, SavedDisk, SnapshotHash,
};
use crabinary::error::CrabinaryError;
use rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use rustc_span::edition::Edition;

use self::semantic::SemanticIndex;

mod semantic;
mod syntax;

const MAX_OVERLAY_BYTES: usize = 16 * 1024 * 1024;
const MAX_AST_DEPTH: usize = 256;
const MAX_WARM_CACHE_ENTRIES: usize = 16;

enum OverlayContent {
    Available(Arc<str>),
    ByteLimit,
    DepthLimit,
    Closed,
}

struct SyncedOverlay {
    generation: u64,
    version: i32,
    digest: SnapshotHash,
    content: OverlayContent,
}

#[derive(Clone, PartialEq, Eq, Hash)]
struct WarmCacheKey {
    local_document: Option<PathBuf>,
    session_id: u64,
    base: SavedDisk,
    config_id: SnapshotHash,
    composite_overlay_hash: SnapshotHash,
    crate_root: PathBuf,
    trusted: bool,
}

struct SemanticQuery<'a> {
    request: &'a InspectOverlayRequest<'a>,
    key: &'a WarmCacheKey,
    workspace: &'a Path,
    document: &'a Path,
    edition: Edition,
}

struct WarmSemanticEntry {
    key: WarmCacheKey,
    index: SemanticIndex,
}

/// Long-lived overlay state and warm semantic index held by `--ipc` and `--worker` sessions.
#[derive(Default)]
pub struct OverlaySessionState {
    overlays: HashMap<(u64, PathBuf), SyncedOverlay>,
    warm_cache: Vec<WarmSemanticEntry>,
}

impl OverlaySessionState {
    /// Accepts only well-formed, monotonically ordered edits or exact retransmissions.
    ///
    /// # Errors
    /// Rejects corrupt digests, stale versions, closed generations and oversized buffers.
    /// A valid over-limit revision still supersedes previous text without retaining the buffer.
    pub fn sync_overlay(
        &mut self,
        session_id: u64,
        (generation, version): (u64, i32),
        digest: SnapshotHash,
        path: &str,
        text: &str,
    ) -> Result<AdapterResponse, CrabinaryError> {
        let content =
            self.record_overlay((session_id, path), (generation, version), digest, text)?;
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
        (session_id, path): (u64, &str),
        (generation, version): (u64, i32),
        digest: SnapshotHash,
        text: &str,
    ) -> Result<&OverlayContent, CrabinaryError> {
        let key = (session_id, normalize_overlay_path(None, path));
        if key.1.as_os_str().is_empty()
            || generation == 0
            || SnapshotHash::hash_bytes(text.as_bytes()) != digest
        {
            return Err(invalid_overlay("invalid document identity or digest"));
        }
        let revision = || SyncedOverlay {
            generation,
            version,
            digest,
            content: if text.len() > MAX_OVERLAY_BYTES {
                OverlayContent::ByteLimit
            } else if exceeds_depth(text) {
                OverlayContent::DepthLimit
            } else {
                OverlayContent::Available(Arc::from(text))
            },
        };
        let current = match self.overlays.entry(key) {
            Entry::Vacant(entry) => entry.insert(revision()),
            Entry::Occupied(entry) => {
                let previous = entry.into_mut();
                let prior = (previous.generation, previous.version);
                if (generation, version) < prior
                    || generation == previous.generation
                        && matches!(previous.content, OverlayContent::Closed)
                    || (generation, version) == prior && digest != previous.digest
                {
                    return Err(invalid_overlay("stale or conflicting overlay revision"));
                }
                if (generation, version) == prior {
                    return Ok(&previous.content);
                }
                *previous = revision();
                previous
            }
        };
        if !matches!(current.content, OverlayContent::Available(_)) {
            self.warm_cache
                .retain(|entry| entry.key.session_id != session_id);
        }
        Ok(&current.content)
    }

    /// Evicts a closed document overlay and restores saved-disk visibility.
    ///
    /// # Errors
    ///
    /// Returns [`CrabinaryError::InvalidInput`] if `document_path` is empty.
    pub fn close_overlay(
        &mut self,
        session_id: u64,
        document_path: &str,
    ) -> Result<AdapterResponse, CrabinaryError> {
        if document_path.is_empty() {
            return Err(CrabinaryError::InvalidInput {
                context: "overlay::close_overlay",
                detail: "document_path cannot be empty".to_owned(),
            });
        }
        let norm = normalize_overlay_path(None, document_path);
        if let Some(previous) = self.overlays.get_mut(&(session_id, norm)) {
            previous.content = OverlayContent::Closed;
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
        let edition = validate_query(req)?;
        let content = self.record_overlay(
            (req.session_id, req.document_path),
            (req.document_generation, req.document_version),
            req.overlay_hash,
            req.document_text,
        )?;
        if !matches!(content, OverlayContent::Available(_)) {
            return unavailable_result(req);
        }
        let norm_doc =
            normalize_overlay_path(Some(Path::new(req.workspace_root)), req.document_path);
        if is_syntax_only_query(&req.query) {
            syntax::inspect_syntax_query(req, &norm_doc, edition)
        } else {
            self.inspect_semantic_query(req, &norm_doc, edition)
        }
    }

    fn inspect_semantic_query(
        &mut self,
        req: &InspectOverlayRequest<'_>,
        norm_doc: &Path,
        edition: Edition,
    ) -> Result<AdapterResponse, CrabinaryError> {
        let ws_root = PathBuf::from(if req.workspace_root.is_empty() {
            "."
        } else {
            req.workspace_root
        });
        let Some(session_overlays) = self.collect_session_overlays(req.session_id, &ws_root)?
        else {
            return unavailable_result(req);
        };
        let crate_root = resolve_crate_root(&ws_root, norm_doc, req.rustc_args);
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
            crate_root,
            trusted: req.trusted,
        };

        let query = SemanticQuery {
            request: req,
            key: &cache_key,
            workspace: &ws_root,
            document: norm_doc,
            edition,
        };
        let cacheable = !req
            .rustc_args
            .iter()
            .any(|arg| arg.starts_with("--extern") || arg.starts_with("-L"));
        if cacheable && let Some(pos) = self.warm_cache.iter().position(|e| e.key == cache_key) {
            let entry = self.warm_cache.remove(pos);
            if entry.index.current(&session_overlays) {
                let result = entry.index.answer(&query, &session_overlays);
                self.warm_cache.push(entry);
                return result;
            }
            if matches!(req.query, OverlayQuery::Rename { .. }) {
                return Ok(AdapterResponse::OverlayResult {
                    request_id: req.request_id,
                    document_generation: req.document_generation,
                    complete: false,
                    diagnostics: Vec::new(),
                    payload: crabinary::adapter::RenamePayload {
                        refusal_reason: Some(
                            "analysis inputs changed; retry the rename".to_owned(),
                        ),
                        edits: Vec::new(),
                    }
                    .to_payload_bytes()?,
                });
            }
        }

        let session_overlays = Arc::new(session_overlays);
        let index = semantic::build_semantic_index(&query, Arc::clone(&session_overlays));
        let result = index.answer(&query, &session_overlays);
        if cacheable {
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

    fn collect_session_overlays(
        &self,
        session_id: u64,
        ws_root: &Path,
    ) -> Result<Option<HashMap<PathBuf, Arc<str>>>, CrabinaryError> {
        let mut out = HashMap::new();
        for ((sid, path), doc) in &self.overlays {
            if *sid != session_id {
                continue;
            }
            let text = match &doc.content {
                OverlayContent::Closed => continue,
                OverlayContent::ByteLimit | OverlayContent::DepthLimit => return Ok(None),
                OverlayContent::Available(text) => text,
            };
            let norm = normalize_lexically(&ws_root.join(path));
            if out.insert(norm, Arc::clone(text)).is_some() {
                return Err(invalid_overlay("ambiguous document path"));
            }
        }
        Ok(Some(out))
    }
}

fn unavailable_result(req: &InspectOverlayRequest<'_>) -> Result<AdapterResponse, CrabinaryError> {
    let payload = match req.query {
        OverlayQuery::References { .. } => {
            return Err(invalid_overlay(
                "reference search is incomplete; retry after refreshing analysis",
            ));
        }
        OverlayQuery::Rename { .. } => crabinary::adapter::RenamePayload {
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

fn valid_overlay_arg(key: &str, value: &str, trusted: bool) -> bool {
    match key {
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

fn validate_query(req: &InspectOverlayRequest<'_>) -> Result<Edition, CrabinaryError> {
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
    let mut root_seen = false;
    let mut edition = None;
    while let Some(arg) = args.next() {
        if arg == "--test" {
            continue;
        }
        if !arg.starts_with(['-', '@']) && has_extension_ci(arg, "rs") && !root_seen {
            root_seen = true;
            continue;
        }
        let (key, value) = if let Some(path) = arg.strip_prefix("-Ldependency=") {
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
    Ok(edition.unwrap_or(Edition::Edition2024))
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

fn normalize_overlay_path(ws_root: Option<&Path>, raw: &str) -> PathBuf {
    let candidate = PathBuf::from(raw);
    let joined = if candidate.is_absolute() {
        candidate
    } else if let Some(root) = ws_root {
        root.join(candidate)
    } else {
        candidate
    };
    normalize_lexically(&joined)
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

fn resolve_crate_root(
    ws_root: &Path,
    doc_path: &Path,
    rustc_args: crabinary::wire::StrListView<'_>,
) -> PathBuf {
    for arg in rustc_args.iter() {
        if has_extension_ci(arg, "rs") && !arg.starts_with('-') {
            return normalize_overlay_path(Some(ws_root), arg);
        }
    }
    let src_lib = normalize_lexically(&ws_root.join("src/lib.rs"));
    let src_main = normalize_lexically(&ws_root.join("src/main.rs"));
    if doc_path == src_main || doc_path == src_lib {
        return doc_path.to_owned();
    }
    if src_lib.is_file() {
        return src_lib;
    }
    if src_main.is_file() {
        return src_main;
    }
    doc_path.to_path_buf()
}

fn hash_rustc_args(args: crabinary::wire::StrListView<'_>) -> SnapshotHash {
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

#[cfg(test)]
mod tests;
