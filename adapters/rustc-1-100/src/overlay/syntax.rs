use std::path::Path;
use std::sync::{Arc, Mutex};

use crabinary_engine::adapter::{
    AdapterResponse, DocumentSymbolItem, DocumentSymbolsPayload, FoldingRangeItem,
    FoldingRangesPayload, InspectOverlayRequest, OverlayQuery, OverlaySpan, SelectionRangeItem,
    SelectionRangesPayload,
};
use crabinary_engine::error::CrabinaryError;
use rustc_ast::ast::{self, AssocItemKind, ItemKind, ModKind, VariantData};
use rustc_ast::visit::{self as ast_visit, Visitor as AstVisitor};
use rustc_ast_pretty::pprust;
use rustc_driver::catch_fatal_errors;
use rustc_lexer::{FrontmatterAllowed, TokenKind, tokenize};
use rustc_parse::lexer::StripTokens;
use rustc_parse::new_parser_from_source_str;
use rustc_session::parse::ParseSess;
use rustc_span::source_map::SourceMap;
use rustc_span::{FileName, Span};

use super::MAX_AST_DEPTH;
use crate::compile::{CapturedDiagnostics, DiagCaptureEmitter};

pub(super) fn inspect_syntax_query(
    req: &InspectOverlayRequest<'_>,
    norm_doc: &Path,
    edition: rustc_span::edition::Edition,
) -> Result<AdapterResponse, CrabinaryError> {
    rustc_span::create_session_if_not_set_then(edition, |_| {
        inspect_syntax_query_inner(req, norm_doc)
    })
}

fn inspect_syntax_query_inner(
    req: &InspectOverlayRequest<'_>,
    norm_doc: &Path,
) -> Result<AdapterResponse, CrabinaryError> {
    let doc_path_str = norm_doc.display().to_string();
    let (mut krate_opt, diags, mut sm, mut limit_hit) =
        parse_overlay_ast(&doc_path_str, req.document_text);
    if krate_opt.is_none()
        && let Some(prefix) = complete_item_prefix(req.document_text)
    {
        let (recovered, _, recovered_map, _) = parse_overlay_ast(&doc_path_str, prefix);
        krate_opt = recovered;
        sm = recovered_map;
        limit_hit = true;
    }
    let has_errors = diags.diagnostics.iter().any(|d| d.severity == 1) || diags.has_errors;

    let payload = match req.query {
        OverlayQuery::DocumentSymbols => {
            let mut items = Vec::new();
            if let Some(ref krate) = krate_opt {
                let mut collector = SymbolCollector {
                    sm: &sm,
                    file_path: req.document_path,
                    items: &mut items,
                    depth: 0,
                    limit_hit: false,
                };
                collector.collect_items(&krate.items);
                limit_hit |= collector.limit_hit;
            }
            DocumentSymbolsPayload(items).to_payload_bytes()?
        }
        OverlayQuery::FoldingRanges => {
            let mut items = collect_comment_and_import_folds(req.document_text);
            if let Some(ref krate) = krate_opt {
                let mut collector = FoldCollector {
                    sm: &sm,
                    items: &mut items,
                    depth: 0,
                    limit_hit: false,
                };
                collector.visit_crate(krate);
                limit_hit |= collector.limit_hit;
            }
            items.sort_by_key(|f| (f.byte_start, f.byte_end));
            items.dedup();
            FoldingRangesPayload(items).to_payload_bytes()?
        }
        OverlayQuery::SelectionRanges { byte_offsets } => {
            let document_end = u32::try_from(req.document_text.len()).unwrap_or(u32::MAX);
            let mut spans = vec![(0, document_end)];
            if let Some(ref krate) = krate_opt {
                let mut collector = SpanCollector {
                    sm: &sm,
                    spans: &mut spans,
                    depth: 0,
                    limit_hit: false,
                };
                collector.visit_crate(krate);
                limit_hit |= collector.limit_hit;
            }
            let items = build_selection_ranges(byte_offsets.iter(), &spans, document_end);
            SelectionRangesPayload(items).to_payload_bytes()?
        }
        OverlayQuery::SyntaxDiagnostics
        | OverlayQuery::SemanticDiagnostics
        | OverlayQuery::Hover { .. }
        | OverlayQuery::Definition { .. }
        | OverlayQuery::References { .. }
        | OverlayQuery::Completion { .. }
        | OverlayQuery::Rename { .. }
        | OverlayQuery::WorkspaceSymbols { .. }
        | OverlayQuery::SignatureHelp { .. }
        | OverlayQuery::SemanticTokens
        | OverlayQuery::InlayHints => Vec::new(),
    };

    Ok(AdapterResponse::OverlayResult {
        request_id: req.request_id,
        document_generation: req.document_generation,
        complete: !has_errors && !limit_hit,
        diagnostics: diags.diagnostics,
        payload,
    })
}

fn complete_item_prefix(text: &str) -> Option<&str> {
    let mut offset = 0;
    let mut depth = 0usize;
    let mut last = 0;
    for token in tokenize(text, FrontmatterAllowed::No) {
        offset += token.len as usize;
        match token.kind {
            TokenKind::OpenBrace | TokenKind::OpenBracket | TokenKind::OpenParen => depth += 1,
            TokenKind::CloseBrace | TokenKind::CloseBracket | TokenKind::CloseParen => {
                depth = depth.checked_sub(1)?;
            }
            _ => (),
        }
        if depth == 0 && matches!(token.kind, TokenKind::CloseBrace | TokenKind::Semi) {
            last = offset;
        }
    }
    (last != 0 && last < text.len()).then(|| &text[..last])
}

fn parse_overlay_ast(
    file_path: &str,
    source_text: &str,
) -> (
    Option<ast::Crate>,
    CapturedDiagnostics,
    Arc<SourceMap>,
    bool,
) {
    let sink = Arc::new(Mutex::new(CapturedDiagnostics::default()));
    let sm = ParseSess::new().clone_source_map();
    let emitter = Box::new(DiagCaptureEmitter::new(
        Some(Arc::clone(&sm)),
        Arc::clone(&sink),
    ));
    let dcx = rustc_errors::DiagCtxt::new(emitter);
    let psess = ParseSess::with_dcx(dcx, Arc::clone(&sm));
    let fname = FileName::Real(rustc_span::RealFileName::from_virtual_path(Path::new(
        file_path,
    )));

    let mut parsed = None;
    let mut fatal = false;
    let _ = catch_fatal_errors(|| {
        match new_parser_from_source_str(
            &psess,
            fname,
            source_text.to_owned(),
            StripTokens::ShebangAndFrontmatter,
        ) {
            Ok(mut parser) => match parser.parse_crate_mod() {
                Ok(krate) => parsed = Some(krate),
                Err(err) => {
                    err.emit();
                    fatal = true;
                }
            },
            Err(errs) => {
                for err in errs {
                    err.emit();
                }
                fatal = true;
            }
        }
    });

    let captured = sink.lock().map_or_else(
        |_| CapturedDiagnostics::default(),
        |mut g| std::mem::take(&mut *g),
    );
    let missing = fatal || parsed.is_none();
    (parsed, captured, sm, missing)
}

fn span_to_byte_range(sm: &SourceMap, span: Span) -> Option<(u32, u32)> {
    if span.is_dummy() {
        return None;
    }
    let lo = sm.lookup_byte_offset(span.lo());
    let hi = sm.lookup_byte_offset(span.hi());
    if lo.sf.stable_id != hi.sf.stable_id || hi.pos.0 < lo.pos.0 {
        return None;
    }
    Some((
        lo.sf.original_relative_byte_pos(span.lo()).0,
        hi.sf.original_relative_byte_pos(span.hi()).0,
    ))
}

struct SymbolCollector<'a> {
    sm: &'a SourceMap,
    file_path: &'a str,
    items: &'a mut Vec<DocumentSymbolItem>,
    depth: usize,
    limit_hit: bool,
}

impl SymbolCollector<'_> {
    fn collect_items(&mut self, items: &[Box<ast::Item>]) {
        if self.depth >= MAX_AST_DEPTH {
            self.limit_hit = true;
            return;
        }
        self.depth += 1;
        for item in items {
            self.visit_ast_item(item);
        }
        self.depth -= 1;
    }

    fn push_symbol(
        &mut self,
        name: String,
        detail: Option<String>,
        kind: u8,
        span: Span,
        sel_span: Span,
        build_children: impl FnOnce(&mut Self),
    ) {
        let Some((s_lo, s_hi)) = span_to_byte_range(self.sm, span) else {
            return;
        };
        let (sel_lo, sel_hi) = span_to_byte_range(self.sm, sel_span).unwrap_or((s_lo, s_hi));
        let idx = self.items.len();
        self.items.push(DocumentSymbolItem {
            name,
            detail,
            kind,
            span: OverlaySpan {
                file: self.file_path.to_owned(),
                byte_start: s_lo,
                byte_end: s_hi,
            },
            selection_span: OverlaySpan {
                file: self.file_path.to_owned(),
                byte_start: sel_lo,
                byte_end: sel_hi,
            },
            child_count: 0,
        });
        let before = self.items.len();
        build_children(self);
        let direct_children = count_direct_children(&self.items[before..]);
        self.items[idx].child_count = direct_children;
    }

    fn visit_ast_item(&mut self, item: &ast::Item) {
        match &item.kind {
            ItemKind::Fn(f) => {
                let sig = format_ast_fn_sig(f.ident, &f.sig);
                self.push_leaf(
                    f.ident.name.as_str().to_owned(),
                    Some(sig),
                    12,
                    item.span,
                    f.ident.span,
                );
            }
            ItemKind::Struct(ident, _, vdata) | ItemKind::Union(ident, _, vdata) => {
                self.push_symbol(
                    ident.name.as_str().to_owned(),
                    None,
                    23,
                    item.span,
                    ident.span,
                    |this| {
                        this.collect_variant_fields(vdata);
                    },
                );
            }
            ItemKind::Enum(ident, _, edef) => self.visit_enum_item(ident, item.span, edef),
            ItemKind::Trait(t) => {
                self.push_symbol(
                    t.ident.name.as_str().to_owned(),
                    None,
                    11,
                    item.span,
                    t.ident.span,
                    |this| {
                        this.collect_assoc_items(&t.items);
                    },
                );
            }
            ItemKind::Impl(imp) => {
                let self_name = pprust::ty_to_string(&imp.self_ty);
                let label = match &imp.of_trait {
                    Some(tr) => format!(
                        "impl {} for {self_name}",
                        pprust::path_to_string(&tr.trait_ref.path)
                    ),
                    None => format!("impl {self_name}"),
                };
                self.push_symbol(label, None, 23, item.span, imp.self_ty.span, |this| {
                    this.collect_assoc_items(&imp.items);
                });
            }
            ItemKind::Mod(_, ident, mod_kind) => {
                self.push_symbol(
                    ident.name.as_str().to_owned(),
                    None,
                    2,
                    item.span,
                    ident.span,
                    |this| {
                        if let ModKind::Loaded(sub_items, _, _) = mod_kind {
                            this.collect_items(sub_items);
                        }
                    },
                );
            }
            ItemKind::Const(c) => self.push_leaf(
                c.ident.name.as_str().to_owned(),
                Some(pprust::ty_to_string(&c.ty)),
                14,
                item.span,
                c.ident.span,
            ),
            ItemKind::Static(s) => self.push_leaf(
                s.ident.name.as_str().to_owned(),
                Some(pprust::ty_to_string(&s.ty)),
                13,
                item.span,
                s.ident.span,
            ),
            ItemKind::TyAlias(t) => self.push_leaf(
                t.ident.name.as_str().to_owned(),
                None,
                26,
                item.span,
                t.ident.span,
            ),
            ItemKind::MacroDef(ident, _) => {
                self.push_leaf(
                    ident.name.as_str().to_owned(),
                    None,
                    12,
                    item.span,
                    ident.span,
                );
            }
            _ => {}
        }
    }

    fn push_leaf(
        &mut self,
        name: String,
        detail: Option<String>,
        kind: u8,
        span: Span,
        sel_span: Span,
    ) {
        self.push_symbol(name, detail, kind, span, sel_span, |_| {});
    }

    fn visit_enum_item(&mut self, ident: &rustc_span::Ident, item_span: Span, edef: &ast::EnumDef) {
        self.push_symbol(
            ident.name.as_str().to_owned(),
            None,
            10,
            item_span,
            ident.span,
            |this| {
                for v in &edef.variants {
                    this.push_symbol(
                        v.ident.name.as_str().to_owned(),
                        None,
                        22,
                        v.span,
                        v.ident.span,
                        |inner| {
                            inner.collect_variant_fields(&v.data);
                        },
                    );
                }
            },
        );
    }

    fn collect_variant_fields(&mut self, vdata: &VariantData) {
        for field in vdata.fields() {
            if let Some(ident) = field.ident {
                self.push_symbol(
                    ident.name.as_str().to_owned(),
                    Some(pprust::ty_to_string(&field.ty)),
                    8,
                    field.span,
                    ident.span,
                    |_| {},
                );
            }
        }
    }

    fn collect_assoc_items(&mut self, assoc: &[Box<ast::AssocItem>]) {
        for item in assoc {
            match &item.kind {
                AssocItemKind::Fn(f) => {
                    let sig = format_ast_fn_sig(f.ident, &f.sig);
                    self.push_symbol(
                        f.ident.name.as_str().to_owned(),
                        Some(sig),
                        6,
                        item.span,
                        f.ident.span,
                        |_| {},
                    );
                }
                AssocItemKind::Const(c) => {
                    self.push_symbol(
                        c.ident.name.as_str().to_owned(),
                        Some(pprust::ty_to_string(&c.ty)),
                        14,
                        item.span,
                        c.ident.span,
                        |_| {},
                    );
                }
                AssocItemKind::Type(t) => {
                    self.push_symbol(
                        t.ident.name.as_str().to_owned(),
                        None,
                        26,
                        item.span,
                        t.ident.span,
                        |_| {},
                    );
                }
                _ => {}
            }
        }
    }
}

fn count_direct_children(slice: &[DocumentSymbolItem]) -> u32 {
    let mut direct = 0_u32;
    let mut idx = 0_usize;
    while idx < slice.len() {
        direct += 1;
        idx += 1 + skip_subtree(&slice[idx + 1..], slice[idx].child_count);
    }
    direct
}

fn skip_subtree(rest: &[DocumentSymbolItem], count: u32) -> usize {
    let mut offset = 0_usize;
    for _ in 0..count {
        if offset >= rest.len() {
            break;
        }
        let child_cnt = rest[offset].child_count;
        offset += 1;
        offset += skip_subtree(&rest[offset..], child_cnt);
    }
    offset
}

fn format_ast_fn_sig(ident: rustc_span::Ident, sig: &ast::FnSig) -> String {
    let params = sig
        .decl
        .inputs
        .iter()
        .map(|param| {
            format!(
                "{}: {}",
                pprust::pat_to_string(&param.pat),
                pprust::ty_to_string(&param.ty)
            )
        })
        .collect::<Vec<_>>()
        .join(", ");
    match &sig.decl.output {
        ast::FnRetTy::Default(_) => format!("fn {}({params})", ident.name),
        ast::FnRetTy::Ty(ty) => {
            format!(
                "fn {}({params}) -> {}",
                ident.name,
                pprust::ty_to_string(ty)
            )
        }
    }
}

fn collect_comment_and_import_folds(text: &str) -> Vec<FoldingRangeItem> {
    let mut folds = Vec::new();
    let mut offset = 0_u32;
    let mut comment_start: Option<u32> = None;
    let mut comment_end = 0_u32;
    let mut comment_lines = 0_u32;

    for tok in tokenize(text, FrontmatterAllowed::No) {
        let end = offset.saturating_add(tok.len);
        match tok.kind {
            TokenKind::LineComment { .. } | TokenKind::BlockComment { .. } => {
                if comment_start.is_none() {
                    comment_start = Some(offset);
                    comment_lines = 1;
                } else {
                    comment_lines += 1;
                }
                comment_end = end;
            }
            TokenKind::Whitespace => {
                let slice = &text[offset as usize..end as usize];
                let newlines = slice.bytes().filter(|&b| b == b'\n').count();
                if newlines > 1
                    && let Some(start) = comment_start.take()
                {
                    if comment_lines > 1
                        || text[start as usize..comment_end as usize].contains('\n')
                    {
                        folds.push(FoldingRangeItem {
                            byte_start: start,
                            byte_end: comment_end,
                            kind: 1,
                        });
                    }
                    comment_lines = 0;
                }
            }
            _ => {
                if let Some(start) = comment_start.take() {
                    if comment_lines > 1
                        || text[start as usize..comment_end as usize].contains('\n')
                    {
                        folds.push(FoldingRangeItem {
                            byte_start: start,
                            byte_end: comment_end,
                            kind: 1,
                        });
                    }
                    comment_lines = 0;
                }
            }
        }
        offset = end;
    }
    if let Some(start) = comment_start
        && (comment_lines > 1 || text[start as usize..comment_end as usize].contains('\n'))
    {
        folds.push(FoldingRangeItem {
            byte_start: start,
            byte_end: comment_end,
            kind: 1,
        });
    }
    folds
}

struct FoldCollector<'a> {
    sm: &'a SourceMap,
    items: &'a mut Vec<FoldingRangeItem>,
    depth: usize,
    limit_hit: bool,
}

impl<'ast> AstVisitor<'ast> for FoldCollector<'_> {
    fn visit_item(&mut self, item: &'ast ast::Item) {
        if self.depth >= MAX_AST_DEPTH {
            self.limit_hit = true;
            return;
        }
        if let Some((start, end)) = span_to_byte_range(self.sm, item.span)
            && end > start
        {
            let kind = if matches!(item.kind, ItemKind::Use(_)) {
                2
            } else {
                0
            };
            self.items.push(FoldingRangeItem {
                byte_start: start,
                byte_end: end,
                kind,
            });
        }
        self.depth += 1;
        ast_visit::walk_item(self, item);
        self.depth -= 1;
    }

    fn visit_block(&mut self, block: &'ast ast::Block) {
        if self.depth >= MAX_AST_DEPTH {
            self.limit_hit = true;
            return;
        }
        if let Some((start, end)) = span_to_byte_range(self.sm, block.span)
            && end > start
        {
            self.items.push(FoldingRangeItem {
                byte_start: start,
                byte_end: end,
                kind: 0,
            });
        }
        self.depth += 1;
        ast_visit::walk_block(self, block);
        self.depth -= 1;
    }
}

struct SpanCollector<'a> {
    sm: &'a SourceMap,
    spans: &'a mut Vec<(u32, u32)>,
    depth: usize,
    limit_hit: bool,
}

impl SpanCollector<'_> {
    fn push_span(&mut self, span: Span) {
        if let Some((lo, hi)) = span_to_byte_range(self.sm, span)
            && hi > lo
        {
            self.spans.push((lo, hi));
        }
    }
}

impl<'ast> AstVisitor<'ast> for SpanCollector<'_> {
    fn visit_item(&mut self, item: &'ast ast::Item) {
        if self.depth >= MAX_AST_DEPTH {
            self.limit_hit = true;
            return;
        }
        self.push_span(item.span);
        self.depth += 1;
        ast_visit::walk_item(self, item);
        self.depth -= 1;
    }

    fn visit_stmt(&mut self, stmt: &'ast ast::Stmt) {
        if self.depth >= MAX_AST_DEPTH {
            self.limit_hit = true;
            return;
        }
        self.push_span(stmt.span);
        self.depth += 1;
        ast_visit::walk_stmt(self, stmt);
        self.depth -= 1;
    }

    fn visit_expr(&mut self, expr: &'ast ast::Expr) {
        if self.depth >= MAX_AST_DEPTH {
            self.limit_hit = true;
            return;
        }
        self.push_span(expr.span);
        self.depth += 1;
        ast_visit::walk_expr(self, expr);
        self.depth -= 1;
    }

    fn visit_pat(&mut self, pat: &'ast ast::Pat) {
        if self.depth >= MAX_AST_DEPTH {
            self.limit_hit = true;
            return;
        }
        self.push_span(pat.span);
        self.depth += 1;
        ast_visit::walk_pat(self, pat);
        self.depth -= 1;
    }

    fn visit_ty(&mut self, ty: &'ast ast::Ty) {
        if self.depth >= MAX_AST_DEPTH {
            self.limit_hit = true;
            return;
        }
        self.push_span(ty.span);
        self.depth += 1;
        ast_visit::walk_ty(self, ty);
        self.depth -= 1;
    }
}

fn build_selection_ranges(
    offsets: impl Iterator<Item = u32>,
    spans: &[(u32, u32)],
    document_end: u32,
) -> Vec<SelectionRangeItem> {
    let mut nodes = Vec::new();
    let mut enclosing = Vec::new();
    for offset in offsets {
        enclosing.clear();
        enclosing.extend(spans.iter().copied().filter(|&(lo, hi)| {
            lo <= offset && (offset < hi || (offset == document_end && offset == hi))
        }));
        enclosing.sort_unstable_by_key(|&(lo, hi)| (hi.saturating_sub(lo), std::cmp::Reverse(lo)));
        let mut child = None;
        enclosing.retain(|&(lo, hi)| {
            if let Some((start, end)) = child
                && (lo > start || hi < end || (lo, hi) == (start, end))
            {
                return false;
            }
            child = Some((lo, hi));
            true
        });
        if enclosing.is_empty() {
            enclosing.push((offset, offset));
        }

        let start_idx = nodes.len();
        for (idx, (lo, hi)) in enclosing.iter().enumerate() {
            let parent = if idx + 1 < enclosing.len() {
                Some(u32::try_from(start_idx + idx + 1).unwrap_or(u32::MAX))
            } else {
                None
            };
            nodes.push(SelectionRangeItem {
                byte_start: *lo,
                byte_end: *hi,
                parent,
            });
        }
    }
    nodes
}

#[cfg(test)]
mod tests;
