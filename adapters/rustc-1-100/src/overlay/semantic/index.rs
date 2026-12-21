use std::collections::{HashMap, HashSet};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use crabinary_engine::adapter::{
    InlayHintItem, OverlaySpan, SEMANTIC_TOKEN_TYPES, SemanticTokenSpan,
};
use rustc_hir as hir;
use rustc_hir::def::{CtorOf, DefKind, Res};
use rustc_hir::def_id::DefId;
use rustc_hir::intravisit::{self as hir_visit, Visitor as HirVisitor};
use rustc_middle::hir::nested_filter;
use rustc_middle::ty::{self, TyCtxt};
use rustc_span::source_map::SourceMap;
use rustc_span::{FileName, Span};

use super::{
    BodyScope, CallSite, DefTargetKey, HoverEntry, Inputs, ResolvedDefInfo, SemanticIndex,
    SemanticQuery,
};
use crate::overlay::normalize_overlay_path;

mod scopes;

fn def_hash(tcx: TyCtxt<'_>, id: DefId) -> u128 {
    u128::from_le_bytes(tcx.def_path_hash(id).0.to_le_bytes())
}

fn def_key(tcx: TyCtxt<'_>, id: DefId) -> DefTargetKey {
    DefTargetKey::Def(def_hash(tcx, id))
}

struct WorkspaceRoot<'a> {
    path: &'a Path,
    unverified: HashSet<PathBuf>,
    span_aliases: HashMap<PathBuf, PathBuf>,
}

pub(super) fn extract_semantic_index_from_tcx(
    tcx: TyCtxt<'_>,
    query: &SemanticQuery<'_>,
    inputs: &Mutex<Inputs>,
) -> Option<SemanticIndex> {
    let _ = tcx.resolver_for_lowering();
    let local_document = query.key.local_document.as_deref();
    if local_document.is_none() {
        tcx.ensure_ok().analysis(());
    }
    let ws_root = &{
        let inputs = inputs.lock().ok()?;
        let mut span_aliases = inputs.external_aliases.clone();
        span_aliases.extend(inputs.source_aliases.iter().cloned());
        WorkspaceRoot {
            path: query.workspace,
            unverified: inputs.unverified_sources.clone(),
            span_aliases,
        }
    };
    let mut index = SemanticIndex {
        has_errors: tcx.dcx().has_errors().is_some(),
        ..SemanticIndex::default()
    };
    let sm = tcx.sess.source_map();

    for local_def in tcx.hir_crate_items(()).definitions() {
        let def_id = local_def.to_def_id();
        let def_kind = tcx.def_kind(def_id);
        if matches!(def_kind, hir::def::DefKind::Use) {
            continue;
        }
        let Some(name_sym) = tcx.opt_item_name(def_id) else {
            continue;
        };
        let name = name_sym.as_str().to_owned();
        let ident_span = tcx
            .def_ident_span(def_id)
            .unwrap_or_else(|| tcx.def_span(def_id));
        let Some(def_span) = span_to_overlay_span(sm, ws_root, ident_span) else {
            continue;
        };

        let key = def_key(tcx, def_id);
        let (kind, _, hover, params) = describe_def(tcx, def_id, def_kind, &name);

        index.hovers.push(HoverEntry {
            span: def_span.clone(),
            contents: hover.clone(),
        });
        index.record_occurrence(&def_span, key, false);
        if let Some(trait_item) = tcx.trait_item_of(def_id) {
            index.unmapped.insert(def_key(tcx, trait_item));
            index.unmapped.insert(key);
        }

        index.defs.insert(
            key,
            ResolvedDefInfo {
                name,
                kind,
                hover,
                def_span,
                container: None,
                is_workspace_local: true,
                params,
            },
        );
    }

    let mut visitor = HirSemanticVisitor {
        local_document,
        tcx,
        ws_root,
        index: &mut index,
        current_typeck: None,
        body_scope: None,
        in_shorthand: false,
    };
    tcx.hir_visit_all_item_likes_in_crate(&mut visitor);

    reconcile_sites(&mut index);
    if local_document.is_some() {
        index.field_sites.clear();
    }
    for hints in index.hints_by_file.values_mut() {
        hints.sort_by_key(|h| h.byte_offset);
        hints.dedup();
    }

    Some(index)
}

fn reconcile_sites(index: &mut SemanticIndex) {
    let range = |token: &SemanticTokenSpan| (token.byte_start, token.byte_start + token.byte_len);
    for (file, tokens) in &mut index.tokens_by_file {
        tokens.sort_unstable_by_key(range);
        tokens.dedup_by(|next, first| {
            let site = range(first);
            if range(next) != site {
                return false;
            }
            if next != first {
                index
                    .ambiguous
                    .entry(file.clone())
                    .or_default()
                    .insert(site);
            }
            true
        });
    }
    for (file, fields) in &index.field_sites {
        let occurrences = index.occurrences.get(file);
        let tokens = index.tokens_by_file.get(file);
        for &site in fields {
            if occurrences.is_some_and(|sites| sites.contains_key(&site))
                || tokens.is_some_and(|spans| spans.binary_search_by_key(&site, range).is_ok())
            {
                index
                    .ambiguous
                    .entry(file.clone())
                    .or_default()
                    .insert(site);
            }
        }
    }
    for (file, conflicts) in &index.ambiguous {
        if let Some(sites) = index.occurrences.get(file) {
            index.unmapped.extend(
                conflicts
                    .iter()
                    .filter_map(|site| sites.get(site))
                    .map(|occurrence| occurrence.target),
            );
        }
        if let Some(tokens) = index.tokens_by_file.get_mut(file) {
            tokens.retain(|token| !conflicts.contains(&range(token)));
        }
    }
}

fn describe_def(
    tcx: TyCtxt<'_>,
    def_id: DefId,
    def_kind: rustc_hir::def::DefKind,
    name: &str,
) -> (u8, u8, String, Vec<(String, String)>) {
    let mut params = Vec::new();
    match def_kind {
        rustc_hir::def::DefKind::Fn | rustc_hir::def::DefKind::AssocFn => {
            let sig = tcx.fn_sig(def_id).instantiate_identity().skip_binder();
            let param_names = tcx.fn_arg_idents(def_id);
            let mut param_strs = Vec::new();
            for (idx, ty) in sig.inputs().iter().enumerate() {
                let pname = param_names
                    .get(idx)
                    .and_then(|opt| *opt)
                    .map_or_else(|| format!("arg{idx}"), |id| id.name.as_str().to_owned());
                let pty = ty.to_string();
                param_strs.push(format!("{pname}: {pty}"));
                params.push((pname, pty));
            }
            let ret = sig.output().to_string();
            let hover = format!("fn {name}({}) -> {ret}", param_strs.join(", "));
            let comp_kind = if def_kind == rustc_hir::def::DefKind::AssocFn {
                2
            } else {
                3
            };
            (12, comp_kind, hover, params)
        }
        rustc_hir::def::DefKind::Struct => (23, 22, format!("struct {name}"), params),
        rustc_hir::def::DefKind::Enum => (10, 13, format!("enum {name}"), params),
        rustc_hir::def::DefKind::Trait => (11, 8, format!("trait {name}"), params),
        rustc_hir::def::DefKind::Mod => (2, 9, format!("mod {name}"), params),
        rustc_hir::def::DefKind::Const | rustc_hir::def::DefKind::AssocConst => {
            let ty = tcx.type_of(def_id).instantiate_identity().skip_norm_wip();
            (14, 21, format!("const {name}: {ty}"), params)
        }
        rustc_hir::def::DefKind::Static { .. } => {
            let ty = tcx.type_of(def_id).instantiate_identity().skip_norm_wip();
            (13, 21, format!("static {name}: {ty}"), params)
        }
        rustc_hir::def::DefKind::Field => {
            let ty = tcx.type_of(def_id).instantiate_identity().skip_norm_wip();
            (8, 5, format!("{name}: {ty}"), params)
        }
        _ => (13, 6, name.to_owned(), params),
    }
}

fn span_to_overlay_span(
    sm: &SourceMap,
    ws_root: &WorkspaceRoot<'_>,
    span: Span,
) -> Option<OverlaySpan> {
    if span.is_dummy() || span.from_expansion() {
        return None;
    }
    let lo = sm.lookup_byte_offset(span.lo());
    let hi = sm.lookup_byte_offset(span.hi());
    if lo.sf.stable_id != hi.sf.stable_id || hi.pos.0 < lo.pos.0 {
        return None;
    }
    let FileName::Real(real) = &lo.sf.name else {
        return None;
    };
    let path = real.local_path()?;
    let absolute;
    let spelling = if path.is_relative() && !ws_root.span_aliases.is_empty() {
        absolute = ws_root.path.join(path);
        absolute.as_path()
    } else {
        path
    };
    let projected = ws_root
        .span_aliases
        .get(spelling)
        .map_or(path, PathBuf::as_path);
    let file = normalize_overlay_path(Some(ws_root.path), projected.to_str()?);
    if ws_root.unverified.contains(&file) {
        return None;
    }
    Some(OverlaySpan {
        file: file.into_os_string().into_string().ok()?,
        byte_start: lo.sf.original_relative_byte_pos(span.lo()).0,
        byte_end: hi.sf.original_relative_byte_pos(span.hi()).0,
    })
}

fn type_token_role(res: Res) -> Option<&'static str> {
    match res {
        Res::PrimTy(_)
        | Res::SelfTyAlias { .. }
        | Res::Def(DefKind::TyAlias | DefKind::AssocTy | DefKind::ForeignTy | DefKind::Union, _) => {
            Some("type")
        }
        Res::SelfCtor(_) | Res::Def(DefKind::Struct | DefKind::Ctor(CtorOf::Struct, _), _) => {
            Some("struct")
        }
        Res::Def(DefKind::Enum, _) => Some("enum"),
        Res::Def(DefKind::Trait | DefKind::TraitAlias, _) => Some("interface"),
        Res::SelfTyParam { .. } | Res::Def(DefKind::TyParam, _) => Some("typeParameter"),
        Res::Def(DefKind::Variant | DefKind::Ctor(CtorOf::Variant, _), _) => Some("enumMember"),
        _ => None,
    }
}

fn semantic_token_type(res: Res) -> Option<u32> {
    let role = match res {
        Res::ToolMod | Res::OpenMod(_) | Res::Def(DefKind::Mod | DefKind::ExternCrate, _) => {
            "namespace"
        }
        Res::Def(DefKind::Fn, _) => "function",
        Res::Def(DefKind::AssocFn, _) => "method",
        Res::Def(DefKind::Field, _) => "property",
        Res::Def(DefKind::Macro(_), _) => "macro",
        Res::Local(_)
        | Res::Def(
            DefKind::Static { .. } | DefKind::Const | DefKind::AssocConst | DefKind::ConstParam,
            _,
        ) => "variable",
        _ => type_token_role(res)?,
    };
    let index = SEMANTIC_TOKEN_TYPES.iter().position(|&name| name == role)?;
    u32::try_from(index).ok()
}

struct HirSemanticVisitor<'a, 'tcx> {
    local_document: Option<&'a Path>,
    tcx: TyCtxt<'tcx>,
    ws_root: &'a WorkspaceRoot<'a>,
    index: &'a mut SemanticIndex,
    current_typeck: Option<&'tcx ty::TypeckResults<'tcx>>,
    body_scope: Option<usize>,
    in_shorthand: bool,
}

impl HirSemanticVisitor<'_, '_> {
    fn sm(&self) -> &SourceMap {
        self.tcx.sess.source_map()
    }

    fn record_field_label(&mut self, ident: rustc_span::Ident) {
        if let Some(span) = span_to_overlay_span(self.sm(), self.ws_root, ident.span)
            && self
                .local_document
                .is_none_or(|doc| Path::new(&span.file) == doc)
        {
            self.index
                .field_sites
                .entry(span.file)
                .or_default()
                .insert((span.byte_start, span.byte_end));
        }
    }

    fn visit_field(
        &mut self,
        ident: rustc_span::Ident,
        shorthand: bool,
        walk: impl FnOnce(&mut Self),
    ) {
        if !shorthand {
            self.record_field_label(ident);
        }
        let previous = std::mem::replace(&mut self.in_shorthand, shorthand);
        walk(self);
        self.in_shorthand = previous;
    }

    fn record_token(&mut self, span: &OverlaySpan, res: Res) {
        let len = span.byte_end.saturating_sub(span.byte_start);
        if len == 0 {
            return;
        }
        let Some(token_type) = semantic_token_type(res) else {
            return;
        };
        self.index
            .tokens_by_file
            .entry(span.file.clone())
            .or_default()
            .push(SemanticTokenSpan {
                byte_start: span.byte_start,
                byte_len: len,
                token_type,
                token_modifiers: 0,
            });
    }

    fn definition_span(&self, id: DefId) -> Span {
        if self.local_document.is_none()
            && !id.is_local()
            && self.tcx.def_kind(id) == DefKind::Fn
            && let Some(span) = self.tcx.def_ident_span(id)
        {
            return span;
        }
        self.tcx.def_span(id)
    }

    fn record_res(&mut self, res: Res, use_span: OverlaySpan) {
        self.record_token(&use_span, res);
        let Some(key) = self.target(res) else { return };
        self.index
            .record_occurrence(&use_span, key, self.in_shorthand);
        if let Res::Def(_, def_id) = res
            && !self.index.defs.contains_key(&key)
            && let Some(def_span) =
                span_to_overlay_span(self.sm(), self.ws_root, self.definition_span(def_id))
            && let Some(item_name) = self.tcx.opt_item_name(def_id)
        {
            let name = item_name.as_str().to_owned();
            let (kind, _, hover, params) =
                describe_def(self.tcx, def_id, self.tcx.def_kind(def_id), &name);
            self.index.defs.insert(
                key,
                ResolvedDefInfo {
                    name,
                    kind,
                    hover,
                    def_span,
                    container: None,
                    is_workspace_local: def_id.is_local(),
                    params,
                },
            );
        }
        let contents = match res {
            Res::Local(id) => self
                .current_typeck
                .and_then(|typeck| typeck.node_type_opt(id))
                .map(|ty| ty.to_string()),
            _ => self.index.defs.get(&key).map(|info| info.hover.clone()),
        };
        if let Some(contents) = contents {
            self.index.hovers.push(HoverEntry {
                span: use_span,
                contents,
            });
        }
    }

    fn record_call(
        &mut self,
        id: DefId,
        span: Span,
        args: &[hir::Expr<'_>],
        first_parameter: usize,
    ) {
        let Some(span) = span_to_overlay_span(self.sm(), self.ws_root, span) else {
            return;
        };
        let target = def_key(self.tcx, id);
        let Some(def) = self.index.defs.get(&target) else {
            return;
        };
        let mut arguments = Vec::with_capacity(args.len());
        for (idx, arg) in args.iter().enumerate() {
            let Some(arg_span) = span_to_overlay_span(self.sm(), self.ws_root, arg.span) else {
                return;
            };
            if arg_span.file != span.file
                || arg_span.byte_start < span.byte_start
                || arg_span.byte_end > span.byte_end
            {
                return;
            }
            arguments.push(arg_span.byte_start..arg_span.byte_end);
            if let Some((pname, _)) = def.params.get(idx + first_parameter) {
                self.index
                    .hints_by_file
                    .entry(PathBuf::from(&span.file))
                    .or_default()
                    .push(InlayHintItem {
                        byte_offset: arg_span.byte_start,
                        label: format!("{pname}:"),
                        kind: 2,
                        padding_left: false,
                        padding_right: true,
                    });
            }
        }
        self.index.call_sites.push(CallSite {
            span,
            target,
            arguments,
            first_parameter,
        });
    }
}

impl<'tcx> HirVisitor<'tcx> for HirSemanticVisitor<'_, 'tcx> {
    type NestedFilter = nested_filter::All;

    fn maybe_tcx(&mut self) -> Self::MaybeTyCtxt {
        self.tcx
    }

    fn visit_body(&mut self, body: &hir::Body<'tcx>) {
        if let Some(doc) = self.local_document
            && span_to_overlay_span(self.sm(), self.ws_root, body.value.span)
                .is_none_or(|span| Path::new(&span.file) != doc)
        {
            return;
        }
        let owner = self.tcx.hir_body_owner_def_id(body.id());
        let prev = self.current_typeck;
        if self.tcx.has_typeck_results(owner) {
            self.current_typeck = Some(self.tcx.typeck(owner));
        }
        let previous_scope = self.body_scope;
        self.body_scope = self.body_scope(owner, body.value.span);
        for param in body.params {
            self.bindings(param.pat, body.value.span);
        }
        hir_visit::walk_body(self, body);
        self.body_scope = previous_scope;
        self.current_typeck = prev;
    }

    fn visit_block(&mut self, block: &'tcx hir::Block<'tcx>) {
        self.block_items(block);
        for stmt in block.stmts {
            if let hir::StmtKind::Let(binding) = stmt.kind
                && block.span.contains(stmt.span)
                && !stmt.span.from_expansion()
            {
                self.bindings(binding.pat, block.span.with_lo(stmt.span.hi()));
            }
        }
        hir_visit::walk_block(self, block);
    }

    fn visit_stmt(&mut self, stmt: &'tcx hir::Stmt<'tcx>) {
        if let hir::StmtKind::Let(let_stmt) = stmt.kind
            && let_stmt.ty.is_none()
            && matches!(let_stmt.source, hir::LocalSource::Normal)
            && let Some(typeck) = self.current_typeck
            && let Some(ty) = typeck.node_type_opt(let_stmt.pat.hir_id)
            && !matches!(ty.kind(), ty::Error(_))
            && let Some(pat_span) = span_to_overlay_span(self.sm(), self.ws_root, let_stmt.pat.span)
        {
            self.index
                .hints_by_file
                .entry(PathBuf::from(&pat_span.file))
                .or_default()
                .push(InlayHintItem {
                    byte_offset: pat_span.byte_end,
                    label: format!(": {ty}"),
                    kind: 1,
                    padding_left: false,
                    padding_right: true,
                });
        }
        hir_visit::walk_stmt(self, stmt);
    }

    fn visit_pat(&mut self, pat: &'tcx hir::Pat<'tcx>) {
        if let hir::PatKind::Binding(_, canonical_hir_id, ident, _) = pat.kind {
            let key = DefTargetKey::Local(canonical_hir_id);
            let Some(span) = span_to_overlay_span(self.sm(), self.ws_root, ident.span) else {
                self.index.unmapped.insert(key);
                return hir_visit::walk_pat(self, pat);
            };
            let hover = self
                .current_typeck
                .and_then(|t| t.node_type_opt(pat.hir_id))
                .map_or_else(
                    || ident.name.as_str().to_owned(),
                    |ty| format!("let {}: {ty}", ident.name),
                );
            self.index.defs.entry(key).or_insert(ResolvedDefInfo {
                name: ident.name.as_str().to_owned(),
                kind: 13,
                hover: hover.clone(),
                def_span: span.clone(),
                container: None,
                is_workspace_local: true,
                params: Vec::new(),
            });
            self.index.hovers.push(HoverEntry {
                span: span.clone(),
                contents: hover,
            });
            self.record_token(&span, Res::Local(canonical_hir_id));
            self.index.record_occurrence(&span, key, self.in_shorthand);
        }
        hir_visit::walk_pat(self, pat);
    }

    fn visit_arm(&mut self, arm: &'tcx hir::Arm<'tcx>) {
        if self.body_scope.is_some() {
            self.bindings(arm.pat, arm.body.span);
            if let Some(guard) = arm.guard {
                self.bindings(arm.pat, guard.span);
                self.condition_bindings(guard, arm.body.span);
            }
        }
        hir_visit::walk_arm(self, arm);
    }

    fn visit_expr(&mut self, expr: &'tcx hir::Expr<'tcx>) {
        if self.body_scope.is_some()
            && let hir::ExprKind::If(condition, then, _) = expr.kind
        {
            self.condition_bindings(condition, then.span);
        }
        if let Some(typeck) = self.current_typeck {
            if let Some(expr_span) = span_to_overlay_span(self.sm(), self.ws_root, expr.span)
                && let Some(ty) = typeck.expr_ty_opt(expr)
                && !matches!(ty.kind(), ty::Error(_))
            {
                self.index.hovers.push(HoverEntry {
                    span: expr_span,
                    contents: format!("{ty}"),
                });
            }

            match expr.kind {
                hir::ExprKind::Path(ref path @ hir::QPath::TypeRelative(_, segment)) => {
                    self.record_path(typeck.qpath_res(path, expr.hir_id), segment.ident.span);
                }
                hir::ExprKind::Field(_, ident) => self.record_field_label(ident),
                hir::ExprKind::MethodCall(seg, recv, args, call_span) => {
                    if let Some((kind, def_id)) = typeck.type_dependent_def(expr.hir_id) {
                        self.record_path(Res::Def(kind, def_id), seg.ident.span);
                        self.receiver(recv, seg.ident.span, def_id);
                        self.record_call(def_id, call_span, args, 1);
                    }
                }
                hir::ExprKind::Call(callee, args) => {
                    if let hir::ExprKind::Path(qpath) = &callee.kind
                        && let Res::Def(_, def_id) = typeck.qpath_res(qpath, callee.hir_id)
                    {
                        self.record_call(def_id, expr.span, args, 0);
                    }
                }
                _ => {}
            }
        }
        hir_visit::walk_expr(self, expr);
    }

    fn visit_field_def(&mut self, field: &'tcx hir::FieldDef<'tcx>) {
        if !field.is_positional() {
            self.record_field_label(field.ident);
        }
        hir_visit::walk_field_def(self, field);
    }

    fn visit_expr_field(&mut self, field: &'tcx hir::ExprField<'tcx>) {
        self.visit_field(field.ident, field.is_shorthand, |visitor| {
            hir_visit::walk_expr_field(visitor, field);
        });
    }

    fn visit_pat_field(&mut self, field: &'tcx hir::PatField<'tcx>) {
        self.visit_field(field.ident, field.is_shorthand, |visitor| {
            hir_visit::walk_pat_field(visitor, field);
        });
    }

    fn visit_path(&mut self, path: &hir::Path<'tcx>, _: hir::HirId) {
        if let Some((last, prefix)) = path.segments.split_last() {
            for segment in prefix {
                if let Res::Def(_, _) = segment.res {
                    self.record_path(segment.res, segment.ident.span);
                }
            }
            self.record_path(path.res, last.ident.span);
        } else if let Some(target) = self.target(path.res) {
            self.index.unmapped.insert(target);
        }
        hir_visit::walk_path(self, path);
    }

    fn visit_use(
        &mut self,
        tree: &'tcx hir::UseTree<'tcx>,
        id: hir::HirId,
        _: hir::def_id::LocalDefId,
    ) {
        if let hir::UseKind::Single(binding) = tree.kind
            && tree
                .prefix
                .segments
                .last()
                .is_none_or(|last| last.ident.name != binding.name)
        {
            for res in tree.prefix.res.present_items() {
                if let Some(target) = self.target(res) {
                    self.index.unmapped.insert(target);
                }
            }
        }
        hir_visit::walk_use(self, tree, id);
    }
}
