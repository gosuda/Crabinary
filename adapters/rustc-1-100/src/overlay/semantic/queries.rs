use std::collections::{HashMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::Arc;

use crabinary_engine::adapter::{
    AdapterResponse, CompletionItemPayload, CompletionPayload, HoverPayload, InlayHintsPayload,
    LocationsPayload, OverlayQuery, OverlaySpan, RenamePayload, SemanticTokensPayload,
    SignatureHelpPayload, SignatureItem, SignatureParam, SnapshotHash, WorkspaceSymbolItem,
    WorkspaceSymbolsPayload, WorkspaceTextEdit,
};
use crabinary_engine::error::CrabinaryError;

use super::{
    DefTargetKey, HoverEntry, ResolvedDefInfo, SemanticIndex, SemanticQuery, build_semantic_index,
};
use crate::overlay::invalid_overlay;

impl SemanticIndex {
    pub(in crate::overlay) fn answer(
        &self,
        query: &SemanticQuery<'_>,
        overlays: &HashMap<PathBuf, Arc<str>>,
    ) -> Result<AdapterResponse, CrabinaryError> {
        let req = query.request;
        let doc = query.document;
        let doc_str = doc.display().to_string();
        let consumer = self.consumer_target(query);
        let analysis_ready = !self.has_errors
            && !self.unknown_target
            && !self.untrusted_macro_seen
            && (self.inputs.sources.get(doc) == Some(&req.overlay_hash) || consumer.is_some());
        let sources_verified = self.inputs.unverified_sources.is_empty();
        let complete = analysis_ready
            && (sources_verified || matches!(req.query, OverlayQuery::Rename { .. }));

        let payload = match req.query {
            OverlayQuery::SemanticDiagnostics
            | OverlayQuery::SyntaxDiagnostics
            | OverlayQuery::DocumentSymbols
            | OverlayQuery::FoldingRanges
            | OverlayQuery::SelectionRanges { .. } => Vec::new(),
            OverlayQuery::Hover { byte_offset } => {
                build_hover_payload(self, &doc_str, byte_offset)?
            }
            OverlayQuery::Definition { byte_offset } => {
                let locs = find_target_at(self, &doc_str, byte_offset)
                    .and_then(|key| self.defs.get(key))
                    .map_or_else(Vec::new, |info| vec![info.def_span.clone()]);
                LocationsPayload(locs).to_payload_bytes()?
            }
            OverlayQuery::References { byte_offset } => {
                if !complete {
                    return Err(invalid_overlay(
                        "references require complete semantic analysis",
                    ));
                }
                let spans = if let Some(target) = consumer {
                    verified_occurrences(self, overlays, target, None)
                } else {
                    find_target_at(self, &doc_str, byte_offset)
                        .and_then(|target| checked_occurrences(self, overlays, target, None))
                }
                .ok_or_else(|| {
                    invalid_overlay(
                        "reference search is incomplete; retry after refreshing analysis",
                    )
                })?;
                LocationsPayload(spans).to_payload_bytes()?
            }
            OverlayQuery::Completion { byte_offset } => {
                build_completions(req.document_text, &doc_str, byte_offset, self)
                    .to_payload_bytes()?
            }
            OverlayQuery::Rename { .. } if !complete => {
                refusal("analysis is incomplete").to_payload_bytes()?
            }
            OverlayQuery::Rename { .. } if !sources_verified => {
                refusal("source scope is unverified").to_payload_bytes()?
            }
            OverlayQuery::Rename {
                byte_offset,
                new_name,
            } => match find_target_at(self, &doc_str, byte_offset) {
                _ if !is_valid_rust_ident(new_name, query.edition) => {
                    refusal("invalid Rust identifier")
                }
                None => refusal("no symbol found at cursor"),
                Some(target) => self
                    .verified_rename(query, overlays, target, new_name)
                    .unwrap_or_else(|| {
                        refusal("source changed or the rename would not preserve resolution")
                    }),
            }
            .to_payload_bytes()?,
            OverlayQuery::WorkspaceSymbols { query } => {
                build_workspace_symbols_payload(self, query)?
            }
            OverlayQuery::SignatureHelp { byte_offset } => {
                build_signature_help(&doc_str, byte_offset, self).to_payload_bytes()?
            }
            OverlayQuery::SemanticTokens => {
                let tokens = self
                    .tokens_by_file
                    .get(&doc_str)
                    .cloned()
                    .unwrap_or_default();
                SemanticTokensPayload(tokens).to_payload_bytes()?
            }
            OverlayQuery::InlayHints => {
                let hints = self.hints_by_file.get(doc).cloned().unwrap_or_default();
                InlayHintsPayload(hints).to_payload_bytes()?
            }
        };

        Ok(AdapterResponse::OverlayResult {
            request_id: req.request_id,
            document_generation: req.document_generation,
            complete,
            diagnostics: self.diagnostics.clone(),
            payload,
        })
    }
}

fn build_hover_payload(
    index: &SemanticIndex,
    doc_str: &str,
    byte_offset: u32,
) -> Result<Vec<u8>, CrabinaryError> {
    if index.ambiguous_at(doc_str, byte_offset) {
        return HoverPayload::default().to_payload_bytes();
    }
    let mut best: Option<&HoverEntry> = None;
    for entry in &index.hovers {
        if entry.span.file == doc_str
            && entry.span.byte_start <= byte_offset
            && byte_offset <= entry.span.byte_end
        {
            let len = entry.span.byte_end - entry.span.byte_start;
            if best.is_none_or(|b| len <= (b.span.byte_end - b.span.byte_start)) {
                best = Some(entry);
            }
        }
    }
    HoverPayload {
        contents: best.map(|b| b.contents.clone()),
        span: best.map(|b| b.span.clone()),
    }
    .to_payload_bytes()
}

fn build_workspace_symbols_payload(
    index: &SemanticIndex,
    query: &str,
) -> Result<Vec<u8>, CrabinaryError> {
    let needle = query.to_ascii_lowercase();
    let mut items = Vec::new();
    for info in index.defs.values() {
        if info.is_workspace_local
            && (needle.is_empty() || info.name.to_ascii_lowercase().contains(&needle))
        {
            items.push(WorkspaceSymbolItem {
                name: info.name.clone(),
                kind: info.kind,
                container: info.container.clone(),
                span: info.def_span.clone(),
            });
        }
    }
    items.sort_by(|a, b| a.name.cmp(&b.name));
    WorkspaceSymbolsPayload(items).to_payload_bytes()
}

fn find_target_at<'a>(
    index: &'a SemanticIndex,
    file: &str,
    byte_offset: u32,
) -> Option<&'a DefTargetKey> {
    if index.ambiguous_at(file, byte_offset) {
        return None;
    }
    index
        .occurrences
        .get(file)?
        .iter()
        .filter(|&(&(start, end), _)| start <= byte_offset && byte_offset <= end)
        .min_by_key(|&(&(start, end), _)| end - start)
        .map(|(_, occurrence)| &occurrence.target)
}

fn binding_name(spelling: &str) -> &str {
    spelling.strip_prefix("r#").unwrap_or(spelling)
}

fn build_completions<'a>(
    text: &'a str,
    file: &str,
    byte_offset: u32,
    source: &'a SemanticIndex,
) -> CompletionPayload {
    let mut result = CompletionPayload {
        is_incomplete: true,
        items: Vec::new(),
    };
    if source.has_errors || source.untrusted_macro_seen {
        return result;
    }
    let prefix = &text[..byte_offset as usize];
    let start = prefix
        .rmatch_indices(|c| !rustc_lexer::is_id_continue(c))
        .next()
        .map_or(0, |(idx, c)| idx + c.len());
    let start = prefix[..start].strip_suffix("r#").map_or(start, str::len);
    let typed = &prefix[start..];
    let before = prefix[..start].trim_end();
    let contains = |span: &OverlaySpan| {
        span.file == file && span.byte_start <= byte_offset && byte_offset <= span.byte_end
    };
    let mut seen = HashSet::new();
    let mut add = |def: Option<&'a ResolvedDefInfo>, alias: Option<&'a str>, priority: u8| {
        let Some(name) = alias.or_else(|| def.map(|info| info.name.as_str())) else {
            return;
        };
        if seen.insert(binding_name(name))
            && name.starts_with(typed)
            && let Some(def) = def
        {
            result.items.push(CompletionItemPayload {
                label: name.to_owned(),
                detail: Some(def.hover.clone()),
                kind: match def.kind {
                    12 if before.ends_with('.') => 2,
                    12 => 3,
                    23 => 22,
                    2 => 9,
                    10 => 13,
                    11 => 8,
                    14 => 21,
                    _ => 6,
                },
                insert_text: None,
                sort_key: format!("{priority}_{name}"),
            });
        }
    };
    if before.ends_with('.') {
        if let Some((_, methods)) = source.receivers.iter().find(|(span, _)| contains(span)) {
            for method in methods {
                add(source.defs.get(method), None, 0);
            }
        }
    } else if before.ends_with("::") {
        if !source.ambiguous_at(file, byte_offset)
            && let Ok(segment_start) = u32::try_from(start)
            && let Some(sites) = source.occurrences.get(file)
            && let Some((&(_, end), occurrence)) = sites
                .range((segment_start, byte_offset)..=(segment_start, u32::MAX))
                .next()
            && let Some(name) = text.get(start..end as usize)
        {
            add(source.defs.get(&occurrence.target), Some(name), 0);
        }
    } else if let Some(body) = source
        .bodies
        .iter()
        .filter(|scope| contains(&scope.span))
        .min_by_key(|scope| scope.span.byte_end - scope.span.byte_start)
    {
        for scope in std::iter::successors(Some(body), |scope| {
            scope.capture_parent.map(|parent| &source.bodies[parent])
        }) {
            for (range, binding) in scope.bindings.iter().rev() {
                if !contains(range) {
                    continue;
                }
                if let DefTargetKey::Def(key) = binding
                    && let Some(values) = source.modules.get(key)
                {
                    for candidates in
                        values.chunk_by(|a, b| binding_name(&a.0) == binding_name(&b.0))
                    {
                        let def = match candidates {
                            [(_, target)] => source.defs.get(target),
                            _ => None,
                        };
                        add(def, Some(&candidates[0].0), 0);
                    }
                } else {
                    add(source.defs.get(binding), None, 0);
                }
            }
        }
        if let Some(module) = source.modules.get(&body.module) {
            for (name, def) in module {
                add(source.defs.get(def), Some(name), 1);
            }
        }
    }
    result.items.sort_by(|a, b| a.sort_key.cmp(&b.sort_key));
    result
}

fn refusal(reason: &str) -> RenamePayload {
    RenamePayload {
        edits: Vec::new(),
        refusal_reason: Some(reason.to_owned()),
    }
}

impl SemanticIndex {
    fn consumer_target(&self, query: &SemanticQuery<'_>) -> Option<&DefTargetKey> {
        let req = query.request;
        let OverlayQuery::References { byte_offset } = req.query else {
            return None;
        };
        if !req.trusted
            || self.inputs.sources.contains_key(query.document)
            || !req
                .rustc_args
                .iter()
                .any(|arg| arg.starts_with("--extern="))
            || fs::read(query.document).ok()? != req.document_text.as_bytes()
        {
            return None;
        }
        let start = usize::try_from(byte_offset).ok()?;
        let mut matches = self.defs.iter().filter(|(_, def)| {
            let span = &def.def_span;
            !def.is_workspace_local
                && Path::new(&span.file) == query.document
                && span.byte_start == byte_offset
                && usize::try_from(span.byte_end)
                    .ok()
                    .and_then(|end| req.document_text.get(start..end))
                    == Some(def.name.as_str())
        });
        let (key, _) = matches.next()?;
        matches.next().is_none().then_some(key)
    }

    fn uneditable(&self, target: &DefTargetKey) -> bool {
        self.unmapped.contains(target) || self.shorthand.contains(target)
    }

    fn verified_rename(
        &self,
        query: &SemanticQuery<'_>,
        overlays: &HashMap<PathBuf, Arc<str>>,
        target: &DefTargetKey,
        new_name: &str,
    ) -> Option<RenamePayload> {
        let def = self.defs.get(target)?;
        if def.name == new_name {
            return None;
        }
        let spans = rustc_span::create_session_if_not_set_then(query.edition, |_| {
            checked_occurrences(self, overlays, target, Some(query.edition))
        })?;
        let mut edited = overlays.clone();
        for file in spans.chunk_by(|a, b| a.file == b.file) {
            let path = PathBuf::from(&file.first()?.file);
            let hash = *self.inputs.sources.get(&path)?;
            let source = verified_source(overlays, &path, hash)?;
            let text = edit_source(&source, file, new_name)?;
            edited.insert(path, Arc::from(text));
        }
        let edited = Arc::new(edited);
        let checked = build_semantic_index(query, Arc::clone(&edited))?;
        if checked.has_errors
            || checked.unknown_target
            || checked.untrusted_macro_seen
            || !checked.inputs.unverified_sources.is_empty()
            || !self.inputs.matches_proposal(&checked.inputs, &edited)
        {
            return None;
        }
        let positions = RenamePositions {
            spans: &spans,
            delta: i64::try_from(new_name.len()).ok()? - i64::try_from(def.name.len()).ok()?,
        };
        let anchor = &def.def_span;
        let resolved = &checked
            .occurrences
            .get(&anchor.file)?
            .get(&positions.site(anchor)?)?
            .target;
        let renamed = checked.defs.get(resolved)?;
        if std::mem::discriminant(target) != std::mem::discriminant(resolved)
            || renamed.kind != def.kind
            || renamed.name != new_name
            || !renamed.is_workspace_local
            || checked.uneditable(resolved)
            || !positions.matches(anchor, &renamed.def_span)
            || !self.preserves_bindings(&checked, &positions, (target, resolved))
        {
            return None;
        }
        let edits = spans
            .into_iter()
            .map(|span| WorkspaceTextEdit {
                expected_file_hash: self.inputs.sources.get(Path::new(&span.file)).copied(),
                file: span.file,
                byte_start: span.byte_start,
                byte_end: span.byte_end,
                new_text: new_name.to_owned(),
            })
            .collect();
        self.current(overlays).then_some(RenamePayload {
            edits,
            refusal_reason: None,
        })
    }

    fn preserves_bindings(
        &self,
        checked: &Self,
        positions: &RenamePositions<'_>,
        (target, resolved): (&DefTargetKey, &DefTargetKey),
    ) -> bool {
        if self.occurrences.len() != checked.occurrences.len() {
            return false;
        }
        for (file, original) in &self.occurrences {
            let Some(edited) = checked.occurrences.get(file) else {
                return false;
            };
            if original.len() != edited.len() {
                return false;
            }
            for ((&range, old), (&mapped, new)) in original.iter().zip(edited) {
                if positions.range(file, range) != Some(mapped)
                    || old.shorthand != new.shorthand
                    || (&old.target == target) != (&new.target == resolved)
                {
                    return false;
                }
                if &old.target != target
                    && !positions.same_binding((self, &old.target), (checked, &new.target))
                {
                    return false;
                }
            }
        }
        true
    }
}

impl super::Inputs {
    fn matches_proposal(&self, checked: &Self, edited: &HashMap<PathBuf, Arc<str>>) -> bool {
        self.dependencies == checked.dependencies
            && self.local_destinations == checked.local_destinations
            && self.sources.len() == checked.sources.len()
            && self.sources.iter().all(|(path, original)| {
                let expected = edited
                    .get(path)
                    .map_or(*original, |text| SnapshotHash::hash_bytes(text.as_bytes()));
                checked.sources.get(path) == Some(&expected)
            })
            && self.lookups.iter().all(|(path, found)| {
                checked.lookups.get(path) == Some(found) || *found && edited.contains_key(path)
            })
            && checked
                .lookups
                .keys()
                .all(|path| self.lookups.contains_key(path))
    }
}

struct RenamePositions<'a> {
    spans: &'a [OverlaySpan],
    delta: i64,
}

impl RenamePositions<'_> {
    fn same_binding(
        &self,
        (original, old): (&SemanticIndex, &DefTargetKey),
        (edited, new): (&SemanticIndex, &DefTargetKey),
    ) -> bool {
        if let (DefTargetKey::Def(a), DefTargetKey::Def(b)) = (old, new)
            && a == b
        {
            return true;
        }
        let (Some(before), Some(after)) = (original.defs.get(old), edited.defs.get(new)) else {
            return false;
        };
        std::mem::discriminant(old) == std::mem::discriminant(new)
            && before.is_workspace_local
            && after.is_workspace_local
            && before.kind == after.kind
            && before.name == after.name
            && self.matches(&before.def_span, &after.def_span)
    }

    fn range(&self, file: &str, (start, end): (u32, u32)) -> Option<(u32, u32)> {
        if self.delta == 0 {
            return Some((start, end));
        }
        let first = self.spans.partition_point(|edit| edit.file.as_str() < file);
        let offset = |pos: u32| {
            let preceding = self.spans[first..]
                .partition_point(|edit| edit.file == file && edit.byte_end <= pos);
            let shift = self.delta.checked_mul(i64::try_from(preceding).ok()?)?;
            u32::try_from(i64::from(pos).checked_add(shift)?).ok()
        };
        Some((offset(start)?, offset(end)?))
    }

    fn site(&self, span: &OverlaySpan) -> Option<(u32, u32)> {
        self.range(&span.file, (span.byte_start, span.byte_end))
    }

    fn matches(&self, original: &OverlaySpan, edited: &OverlaySpan) -> bool {
        original.file == edited.file
            && self.site(original) == Some((edited.byte_start, edited.byte_end))
    }
}

fn verified_source(
    overlays: &HashMap<PathBuf, Arc<str>>,
    path: &Path,
    expected: SnapshotHash,
) -> Option<Arc<str>> {
    let text = overlays
        .get(path)
        .cloned()
        .or_else(|| fs::read_to_string(path).ok().map(Arc::from))?;
    (SnapshotHash::hash_bytes(text.as_bytes()) == expected).then_some(text)
}

fn edit_source(original: &str, spans: &[OverlaySpan], new_name: &str) -> Option<String> {
    let retained = spans.iter().try_fold(original.len(), |len, span| {
        len.checked_sub((span.byte_end - span.byte_start) as usize)
    })?;
    let len = retained.checked_add(new_name.len().checked_mul(spans.len())?)?;
    if len > crate::overlay::MAX_OVERLAY_BYTES {
        return None;
    }
    let mut text = String::with_capacity(len);
    let mut cursor = 0;
    for span in spans {
        text.push_str(original.get(cursor..span.byte_start as usize)?);
        cursor = span.byte_end as usize;
        text.push_str(new_name);
    }
    text.push_str(original.get(cursor..)?);
    Some(text)
}

#[derive(Default)]
struct MacroInput<'a> {
    previous_ident: Option<&'a str>,
    invocation: bool,
    depth: u32,
}

impl<'a> MacroInput<'a> {
    fn observe(
        &mut self,
        kind: rustc_lexer::TokenKind,
        text: &'a str,
        edition: rustc_span::edition::Edition,
    ) {
        use rustc_lexer::TokenKind;
        match kind {
            TokenKind::Whitespace
            | TokenKind::LineComment { .. }
            | TokenKind::BlockComment { .. } => return,
            TokenKind::OpenParen | TokenKind::OpenBrace | TokenKind::OpenBracket
                if self.invocation || self.depth != 0 =>
            {
                self.depth += 1;
            }
            TokenKind::CloseParen | TokenKind::CloseBrace | TokenKind::CloseBracket => {
                self.depth = self.depth.saturating_sub(1);
            }
            _ => {}
        }
        self.invocation = kind == TokenKind::Bang
            && self
                .previous_ident
                .is_some_and(|name| !rustc_span::Symbol::intern(name).is_reserved(|| edition));
        self.previous_ident =
            matches!(kind, TokenKind::Ident | TokenKind::RawIdent).then_some(text);
    }
}

fn checked_occurrences(
    index: &SemanticIndex,
    overlays: &HashMap<PathBuf, Arc<str>>,
    target: &DefTargetKey,
    rename_edition: Option<rustc_span::edition::Edition>,
) -> Option<Vec<OverlaySpan>> {
    let def = index.defs.get(target)?;
    if !def.is_workspace_local {
        return None;
    }
    let sites = verified_occurrences(index, overlays, target, rename_edition)?;
    sites.contains(&def.def_span).then_some(sites)
}

fn verified_occurrences(
    index: &SemanticIndex,
    overlays: &HashMap<PathBuf, Arc<str>>,
    target: &DefTargetKey,
    rename_edition: Option<rustc_span::edition::Edition>,
) -> Option<Vec<OverlaySpan>> {
    use rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};

    let def = index.defs.get(target)?;
    if index.uneditable(target) {
        return None;
    }
    let mut result = Vec::new();
    for (file, occurrences) in &index.occurrences {
        for (&(byte_start, byte_end), occurrence) in occurrences {
            if &occurrence.target == target {
                index.inputs.sources.get(Path::new(file))?;
                result.push(OverlaySpan {
                    file: file.clone(),
                    byte_start,
                    byte_end,
                });
            }
        }
    }
    let local = matches!(target, DefTargetKey::Local(_));
    let mut verified = 0;
    for (path, expected) in &index.inputs.sources {
        let text = verified_source(overlays, path, *expected)?;
        let file = path.to_str()?;
        let occurrences = index.occurrences.get(file);
        let fields = index.field_sites.get(file);
        let mut macro_input = MacroInput::default();
        let mut end = 0_u32;
        for token in tokenize(&text, FrontmatterAllowed::No) {
            let start = end;
            end = start.checked_add(token.len)?;
            let ident = text.get(start as usize..end as usize)?;
            if let Some(edition) = rename_edition {
                macro_input.observe(token.kind, ident, edition);
            }
            if !matches!(token.kind, TokenKind::Ident | TokenKind::RawIdent) {
                continue;
            }
            let name = ident.strip_prefix("r#").unwrap_or(ident);
            if name != def.name {
                continue;
            }
            let range = (start, end);
            let binding = occurrences
                .and_then(|sites| sites.get(&range))
                .map(|occurrence| &occurrence.target);
            if fields.is_some_and(|sites| sites.contains(&range)) {
                if binding.is_some() || !local || macro_input.depth != 0 {
                    return None;
                }
                continue;
            }
            let binding = binding?;
            if binding == target {
                if macro_input.depth != 0 || ident != def.name {
                    return None;
                }
                verified += 1;
            } else if index.unmapped.contains(binding)
                || !local && index.shorthand.contains(binding)
            {
                return None;
            }
        }
    }
    (verified == result.len()).then_some(result)
}

fn is_valid_rust_ident(ident: &str, edition: rustc_span::edition::Edition) -> bool {
    ident != "_"
        && rustc_lexer::is_ident(ident)
        && rustc_span::create_session_if_not_set_then(edition, |_| {
            !rustc_span::Symbol::intern(ident).is_reserved(|| edition)
        })
}

fn build_signature_help(
    file: &str,
    byte_offset: u32,
    index: &SemanticIndex,
) -> SignatureHelpPayload {
    let Some(site) = index
        .call_sites
        .iter()
        .filter(|site| {
            site.span.file == file
                && site.span.byte_start <= byte_offset
                && byte_offset < site.span.byte_end
        })
        .min_by_key(|site| site.span.byte_end - site.span.byte_start)
    else {
        return SignatureHelpPayload::default();
    };
    let Some(def) = index.defs.get(&site.target) else {
        return SignatureHelpPayload::default();
    };
    let ordinal = site.arguments.partition_point(|arg| arg.end < byte_offset);
    let active = (site.first_parameter + ordinal).min(def.params.len().saturating_sub(1));
    let active_param = u32::try_from(active).unwrap_or(0);

    let mut params = Vec::new();
    let mut search_from = def.hover.find('(').map_or(0, |p| p + 1);
    for (pname, pty) in &def.params {
        let needle = format!("{pname}: {pty}");
        if let Some(rel) = def.hover[search_from..].find(&needle) {
            let start = search_from + rel;
            let end = start + needle.len();
            params.push(SignatureParam {
                label_start: u32::try_from(start).unwrap_or(0),
                label_end: u32::try_from(end).unwrap_or(0),
            });
            search_from = end;
        }
    }

    SignatureHelpPayload {
        signatures: vec![SignatureItem {
            label: def.hover.clone(),
            documentation: None,
            params,
        }],
        active_signature: 0,
        active_parameter: active_param,
    }
}
