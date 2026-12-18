use rustc_hir as hir;
use rustc_hir::def::{Namespace, Res};
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_middle::ty;
use rustc_span::Span;

use super::{BodyScope, DefTargetKey, HirSemanticVisitor, def_key, span_to_overlay_span};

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

    pub(super) fn block_items(&mut self, block: &hir::Block<'_>) {
        let Some(scope) = self.body_scope else { return };
        for stmt in block.stmts {
            if let hir::StmtKind::Item(item) = stmt.kind
                && !stmt.span.from_expansion()
                && block.span.contains(stmt.span)
                && self.tcx.def_kind(item.owner_id.def_id).ns() == Some(Namespace::ValueNS)
                && let Some(range) = span_to_overlay_span(self.sm(), self.ws_root, block.span)
            {
                let target = def_key(self.tcx, item.owner_id.def_id.to_def_id());
                self.index.bodies[scope].bindings.push((range, target));
            }
        }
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
        let module = u128::from_le_bytes(tcx.def_path_hash(id.to_def_id()).0.to_le_bytes());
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
                    Some((child.ident.name.to_string(), def_key(tcx, target)))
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
