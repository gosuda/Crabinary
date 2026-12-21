use std::collections::hash_map::Entry;

use rustc_hir as hir;
use rustc_hir::def::{DefKind, Namespace, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_metadata::creader::CStore;
use rustc_middle::middle::resolve::ModChild;
use rustc_middle::ty;
use rustc_span::{Ident, Span, kw};

use super::{
    BodyScope, DefTargetKey, HirSemanticVisitor, ResolvedDefInfo, def_hash, def_key, describe_def,
    span_to_overlay_span,
};

struct BlockValue {
    binding: Ident,
    target: DefId,
    glob: bool,
}

fn block_item_values(tcx: ty::TyCtxt<'_>, item: &hir::Item<'_>, names: &mut Vec<BlockValue>) {
    let id = item.owner_id.def_id;
    let target = match &item.kind {
        hir::ItemKind::Use(tree) => return block_imports(tcx, tree, id, names),
        hir::ItemKind::ForeignMod { items, .. } => {
            for &foreign_id in *items {
                let foreign = tcx.hir_foreign_item(foreign_id);
                if matches!(
                    &foreign.kind,
                    hir::ForeignItemKind::Fn(..) | hir::ForeignItemKind::Static(..)
                ) && foreign.ident.name != kw::Underscore
                {
                    names.push(BlockValue {
                        binding: foreign.ident,
                        target: foreign.owner_id.def_id.to_def_id(),
                        glob: false,
                    });
                }
            }
            return;
        }
        hir::ItemKind::Struct(_, _, data) => data.ctor_def_id(),
        _ if tcx.def_kind(id).ns() == Some(Namespace::ValueNS) => Some(id),
        _ => None,
    };
    if let Some(target) = target
        && let Some(binding) = item.kind.ident()
        && binding.name != kw::Underscore
    {
        names.push(BlockValue {
            binding,
            target: target.to_def_id(),
            glob: false,
        });
    }
}

fn block_imports(
    tcx: ty::TyCtxt<'_>,
    tree: &hir::UseTree<'_>,
    from: LocalDefId,
    names: &mut Vec<BlockValue>,
) {
    match tree.kind {
        hir::UseKind::Single(binding) => {
            if binding.name != kw::Underscore
                && let Some(Res::Def(_, target)) = tree.prefix.res.value_ns
            {
                names.push(BlockValue {
                    binding,
                    target,
                    glob: false,
                });
            }
        }
        hir::UseKind::Nested { items } => {
            for (child, _, id) in items {
                block_imports(tcx, child, *id, names);
            }
        }
        hir::UseKind::Glob => {
            let source = tree.prefix.res.type_ns.or(tree.prefix.res.value_ns);
            if let Some(Res::Def(DefKind::Mod | DefKind::Enum, module)) = source {
                glob_values(tcx, module, from, names);
            }
        }
    }
}

fn glob_values(tcx: ty::TyCtxt<'_>, module: DefId, from: LocalDefId, names: &mut Vec<BlockValue>) {
    let children = match module.as_local() {
        Some(id) => tcx.module_children_local(id),
        None => tcx.module_children(module),
    };
    let mut add = |child: &ModChild, alternative: Option<DefId>| {
        if let Res::Def(kind, target) = child.res
            && kind.ns() == Some(Namespace::ValueNS)
            && child.ident.name != kw::Underscore
            && child.vis.is_accessible_from(from, tcx)
        {
            for target in std::iter::once(target).chain(alternative) {
                names.push(BlockValue {
                    binding: child.ident,
                    target,
                    glob: true,
                });
            }
        }
    };
    for child in children {
        add(child, None);
    }
    if let Some(id) = module.as_local() {
        if let Some(conflicts) = tcx.resolutions(()).ambig_module_children.get(&id) {
            for conflict in conflicts {
                add(&conflict.main, conflict.second.res.opt_def_id());
            }
        }
    } else {
        for conflict in CStore::from_tcx(tcx).ambig_module_children_untracked(tcx, module) {
            add(&conflict.main, conflict.second.res.opt_def_id());
        }
    }
}

impl<'tcx> HirSemanticVisitor<'_, 'tcx> {
    pub(super) fn record_path(&mut self, res: Res, span: Span) {
        if let Some(use_span) = span_to_overlay_span(self.sm(), self.ws_root, span) {
            self.record_res(res, use_span);
        } else if let Some(target) = self.target(res) {
            self.index.unmapped.insert(target);
        }
    }

    pub(super) fn target(&self, res: Res) -> Option<DefTargetKey> {
        match res {
            Res::Def(_, id) => Some(def_key(self.tcx, id)),
            Res::Local(id) => Some(DefTargetKey::Local(id)),
            _ => None,
        }
    }

    fn block_value(&mut self, id: DefId) -> DefTargetKey {
        let tcx = self.tcx;
        let key = def_key(tcx, id);
        if let ctor @ DefKind::Ctor(..) = tcx.def_kind(id)
            && let Entry::Vacant(slot) = self.index.defs.entry(key)
            && let Some(def_span) =
                span_to_overlay_span(tcx.sess.source_map(), self.ws_root, tcx.def_span(id))
        {
            let name = tcx.item_name(id).as_str().to_owned();
            let (kind, _, hover, params) = describe_def(tcx, id, ctor, &name);
            slot.insert(ResolvedDefInfo {
                name,
                kind,
                hover,
                def_span,
                container: None,
                is_workspace_local: id.is_local(),
                params,
            });
        }
        key
    }

    pub(super) fn block_items(&mut self, block: &hir::Block<'_>) {
        let Some(scope) = self.body_scope else { return };
        let tcx = self.tcx;
        let mut group = None;
        let mut names = Vec::new();
        for stmt in block.stmts {
            let hir::StmtKind::Item(item) = stmt.kind else {
                continue;
            };
            if !stmt.span.from_expansion() && !block.span.contains(stmt.span) {
                continue;
            }
            block_item_values(tcx, tcx.hir_item(item), &mut names);
            if !names.is_empty() {
                group.get_or_insert(item.owner_id.def_id);
            }
        }
        let Some(id) = group else { return };
        let Some(range) = span_to_overlay_span(self.sm(), self.ws_root, block.span) else {
            return;
        };
        let key = def_hash(tcx, id.to_def_id());
        names.sort_unstable_by_key(|item| (item.binding.name, item.glob));
        names.dedup_by(|next, first| {
            next.binding.name == first.binding.name && (!first.glob || next.target == first.target)
        });
        let values = names
            .into_iter()
            .map(|item| (item.binding.to_string(), self.block_value(item.target)))
            .collect();
        self.index.modules.insert(key, values);
        self.index.bodies[scope]
            .bindings
            .push((range, DefTargetKey::Def(key)));
    }

    pub(super) fn bindings(&mut self, pattern: &hir::Pat<'_>, span: Span) {
        let Some(scope) = self.body_scope else { return };
        let Some(range) = span_to_overlay_span(self.sm(), self.ws_root, span) else {
            return;
        };
        pattern.each_binding(|_, id, _, ident| {
            if !ident.span.from_expansion() {
                self.index.bodies[scope]
                    .bindings
                    .push((range.clone(), DefTargetKey::Local(id)));
            }
        });
    }

    pub(super) fn condition_bindings(&mut self, condition: &hir::Expr<'_>, scope: Span) {
        match condition.kind {
            hir::ExprKind::Let(binding) => self.bindings(binding.pat, scope),
            hir::ExprKind::Binary(op, left, right) if op.node == hir::BinOpKind::And => {
                let rest = if !op.span.from_expansion() && op.span.hi() <= scope.lo() {
                    scope.with_lo(op.span.hi())
                } else {
                    scope
                };
                self.condition_bindings(left, rest);
                self.condition_bindings(right, scope);
            }
            _ => {}
        }
    }

    pub(super) fn body_scope(&mut self, owner: LocalDefId, span: Span) -> Option<usize> {
        self.local_document?;
        let span = span_to_overlay_span(self.sm(), self.ws_root, span)?;
        let tcx = self.tcx;
        let id = tcx.parent_module_from_def_id(owner).to_local_def_id();
        let module = def_hash(tcx, id.to_def_id());
        self.index.modules.entry(module).or_insert_with(|| {
            tcx.module_children_local(id)
                .iter()
                .filter_map(|child| {
                    let target = child.res.opt_def_id()?;
                    if !target.is_local()
                        || child.ident.span.from_expansion()
                        || !child.vis.is_accessible_from(id, tcx)
                    {
                        return None;
                    }
                    Some((child.ident.to_string(), def_key(tcx, target)))
                })
                .collect()
        });
        let n = self.index.bodies.len();
        self.index.bodies.push(BodyScope {
            span,
            module,
            capture_parent: if tcx.def_kind(owner) == hir::def::DefKind::Closure {
                self.body_scope
            } else {
                None
            },
            bindings: Vec::new(),
        });
        Some(n)
    }

    pub(super) fn receiver(&mut self, recv: &hir::Expr<'tcx>, method: Span, selected: DefId) {
        let Some(span) = span_to_overlay_span(self.sm(), self.ws_root, method) else {
            return;
        };
        let Some(ty) = self
            .current_typeck
            .and_then(|t| t.expr_ty_adjusted_opt(recv))
        else {
            return;
        };
        let tcx = self.tcx;
        let mut targets = vec![def_key(tcx, selected)];
        let receiver = ty.peel_refs();
        if let ty::Adt(adt, _) = receiver.kind()
            && adt.did().is_local()
        {
            for &impl_id in tcx.inherent_impls(adt.did()) {
                if tcx.type_of(impl_id).instantiate_identity().skip_norm_wip() != receiver
                    || tcx.generics_of(impl_id).count() != 0
                {
                    continue;
                }
                for item in tcx.associated_items(impl_id).in_definition_order() {
                    if item.is_method()
                        && item.def_id != selected
                        && item
                            .visibility(tcx)
                            .is_accessible_from(recv.hir_id.owner.def_id, tcx)
                    {
                        let sig = tcx.fn_sig(item.def_id).instantiate_identity().skip_binder();
                        if sig.inputs().first().is_some_and(|input| matches!(input.kind(), ty::Ref(_, base, hir::Mutability::Not) if *base == receiver)) {
                            targets.push(def_key(tcx, item.def_id));
                        }
                    }
                }
            }
        }
        self.index.receivers.push((span, targets));
    }
}
