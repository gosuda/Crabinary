use std::ops::RangeFrom;

use rustc_middle::mir::visit::MutVisitor;
use rustc_middle::mir::{
    BasicBlock, BasicBlockData, Body, Local, LocalDecl, Location, MentionedItem,
    OUTERMOST_SOURCE_SCOPE, Operand, Place, RETURN_PLACE, Rvalue, START_BLOCK, SourceInfo,
    SourceScope, SourceScopeData, Statement, StatementKind, Terminator, TerminatorKind,
    UnwindAction, WithRetag,
};
use rustc_middle::ty::{Instance, Ty, TyCtxt};
use rustc_session::config::DebugInfo;

pub(super) fn inline_callee_into_caller<'tcx>(
    tcx: TyCtxt<'tcx>,
    host_body: &mut Body<'tcx>,
    call_block: BasicBlock,
    callee: Instance<'tcx>,
    callsite_info: SourceInfo,
    mut inlined_body: Body<'tcx>,
) {
    let term = host_body[call_block].terminator().clone();
    let TerminatorKind::Call {
        func,
        args,
        destination,
        target,
        unwind,
        ..
    } = term.kind
    else {
        return;
    };
    let func_ty = func.ty(&host_body.local_decls, tcx);

    let return_block = target.map(|tgt| {
        let data = BasicBlockData::new(
            Some(Terminator {
                source_info: term.source_info,
                kind: TerminatorKind::Goto { target: tgt },
                attributes: std::iter::empty().collect(),
            }),
            host_body[tgt].is_cleanup,
        );
        host_body.basic_blocks_mut().push(data)
    });

    let dest_ty = destination.ty(&host_body.local_decls, tcx).ty;
    let dest_local = push_inline_temp(host_body, call_block, callsite_info, dest_ty, return_block);

    let arg_locals: Vec<Local> = args
        .into_iter()
        .map(|arg| {
            materialize_arg_local(
                tcx,
                host_body,
                call_block,
                callsite_info,
                arg.node,
                return_block,
            )
        })
        .collect();

    let mut integrator = CalleeIntegrator {
        tcx,
        args: &arg_locals,
        new_locals: host_body.local_decls.next_index()..,
        new_scopes: host_body.source_scopes.next_index()..,
        new_blocks: host_body.basic_blocks.next_index()..,
        destination: dest_local,
        callsite_scope: host_body.source_scopes[callsite_info.scope].clone(),
        callsite_info,
        callee,
        cleanup_block: unwind,
        in_cleanup_block: false,
        return_block,
    };
    integrator.visit_body(&mut inlined_body);

    if let Some(ret_bb) = return_block {
        host_body[ret_bb].statements.insert(
            0,
            Statement::new(
                callsite_info,
                StatementKind::Assign(Box::new((
                    destination,
                    Rvalue::Use(Operand::Move(dest_local.into()), WithRetag::Yes),
                ))),
            ),
        );
    }

    append_inlined_body_blocks(
        tcx,
        host_body,
        call_block,
        callsite_info,
        &integrator,
        &mut inlined_body,
    );

    if let Some(req) = host_body.required_consts.as_mut() {
        req.extend(
            inlined_body
                .required_consts()
                .iter()
                .filter(|ct| ct.const_.is_required_const())
                .copied(),
        );
    }
    let callee_item = MentionedItem::Fn(func_ty);
    if let Some(mentioned) = host_body.mentioned_items.as_mut() {
        if !mentioned.iter().any(|item| item.node == callee_item) {
            mentioned.push(rustc_span::Spanned {
                node: callee_item,
                span: callsite_info.span,
            });
        }
        mentioned.extend(inlined_body.mentioned_items().iter().copied());
    }
}

fn append_inlined_body_blocks<'tcx>(
    tcx: TyCtxt<'tcx>,
    host_body: &mut Body<'tcx>,
    call_block: BasicBlock,
    callsite_info: SourceInfo,
    integrator: &CalleeIntegrator<'_, 'tcx>,
    inlined_body: &mut Body<'tcx>,
) {
    host_body
        .local_decls
        .extend(inlined_body.drain_vars_and_temps());
    host_body
        .source_scopes
        .append(&mut inlined_body.source_scopes);
    if tcx.sess.opts.debuginfo == DebugInfo::Full {
        host_body
            .var_debug_info
            .append(&mut inlined_body.var_debug_info);
    } else {
        for bb in inlined_body.basic_blocks_mut() {
            bb.drop_debuginfo();
        }
    }
    let start_mapped = integrator.map_block(START_BLOCK);
    host_body
        .basic_blocks_mut()
        .append(inlined_body.basic_blocks_mut());
    host_body[call_block].terminator = Some(Terminator {
        source_info: callsite_info,
        kind: TerminatorKind::Goto {
            target: start_mapped,
        },
        attributes: std::iter::empty().collect(),
    });
}

fn push_inline_temp<'tcx>(
    caller_body: &mut Body<'tcx>,
    call_block: BasicBlock,
    callsite_info: SourceInfo,
    ty: Ty<'tcx>,
    return_block: Option<BasicBlock>,
) -> Local {
    let local = caller_body
        .local_decls
        .push(LocalDecl::new(ty, callsite_info.span));
    caller_body[call_block].statements.push(Statement::new(
        callsite_info,
        StatementKind::StorageLive(local),
    ));
    if let Some(ret_bb) = return_block {
        caller_body[ret_bb].statements.insert(
            0,
            Statement::new(callsite_info, StatementKind::StorageDead(local)),
        );
    }
    local
}

fn materialize_arg_local<'tcx>(
    tcx: TyCtxt<'tcx>,
    caller_body: &mut Body<'tcx>,
    call_block: BasicBlock,
    callsite_info: SourceInfo,
    arg: Operand<'tcx>,
    return_block: Option<BasicBlock>,
) -> Local {
    let arg_ty = arg.ty(&caller_body.local_decls, tcx);
    let local = push_inline_temp(caller_body, call_block, callsite_info, arg_ty, return_block);
    caller_body[call_block].statements.push(Statement::new(
        callsite_info,
        StatementKind::Assign(Box::new((
            Place::from(local),
            Rvalue::Use(arg, WithRetag::Yes),
        ))),
    ));
    local
}

struct CalleeIntegrator<'a, 'tcx> {
    tcx: TyCtxt<'tcx>,
    args: &'a [Local],
    new_locals: RangeFrom<Local>,
    new_scopes: RangeFrom<SourceScope>,
    new_blocks: RangeFrom<BasicBlock>,
    destination: Local,
    callsite_scope: SourceScopeData<'tcx>,
    callsite_info: SourceInfo,
    callee: Instance<'tcx>,
    cleanup_block: UnwindAction,
    in_cleanup_block: bool,
    return_block: Option<BasicBlock>,
}

impl CalleeIntegrator<'_, '_> {
    fn map_local(&self, local: Local) -> Local {
        if local == RETURN_PLACE {
            self.destination
        } else {
            let idx = local.index() - 1;
            if idx < self.args.len() {
                self.args[idx]
            } else {
                self.new_locals.start + (idx - self.args.len())
            }
        }
    }

    fn map_scope(&self, scope: SourceScope) -> SourceScope {
        self.new_scopes.start + scope.index()
    }

    fn map_block(&self, block: BasicBlock) -> BasicBlock {
        self.new_blocks.start + block.index()
    }

    fn map_unwind(&self, unwind: UnwindAction) -> UnwindAction {
        if self.in_cleanup_block {
            return unwind;
        }
        match unwind {
            UnwindAction::Unreachable | UnwindAction::Terminate(_) => unwind,
            UnwindAction::Cleanup(target) => UnwindAction::Cleanup(self.map_block(target)),
            UnwindAction::Continue => self.cleanup_block,
        }
    }
}

impl<'tcx> MutVisitor<'tcx> for CalleeIntegrator<'_, 'tcx> {
    fn tcx(&self) -> TyCtxt<'tcx> {
        self.tcx
    }

    fn visit_local(
        &mut self,
        local: &mut Local,
        _ctxt: rustc_middle::mir::visit::PlaceContext,
        _location: Location,
    ) {
        *local = self.map_local(*local);
    }

    fn visit_source_scope_data(&mut self, scope_data: &mut SourceScopeData<'tcx>) {
        self.super_source_scope_data(scope_data);
        if scope_data.parent_scope.is_none() {
            scope_data.parent_scope = Some(self.callsite_info.scope);
            scope_data.inlined_parent_scope = if self.callsite_scope.inlined.is_some() {
                Some(self.callsite_info.scope)
            } else {
                self.callsite_scope.inlined_parent_scope
            };
            scope_data.inlined = Some((self.callee, self.callsite_info.span));
        } else if scope_data.inlined_parent_scope.is_none() {
            scope_data.inlined_parent_scope = Some(self.map_scope(OUTERMOST_SOURCE_SCOPE));
        }
    }

    fn visit_source_scope(&mut self, scope: &mut SourceScope) {
        *scope = self.map_scope(*scope);
    }

    fn visit_basic_block_data(&mut self, block: BasicBlock, data: &mut BasicBlockData<'tcx>) {
        self.in_cleanup_block = data.is_cleanup;
        self.super_basic_block_data(block, data);
        self.in_cleanup_block = false;
    }

    fn visit_terminator(&mut self, terminator: &mut Terminator<'tcx>, loc: Location) {
        if matches!(terminator.kind, TerminatorKind::Return) {
            self.visit_source_info(&mut terminator.source_info);
        } else {
            self.super_terminator(terminator, loc);
        }
        match terminator.kind {
            TerminatorKind::Goto { ref mut target, .. } => *target = self.map_block(*target),
            TerminatorKind::SwitchInt {
                ref mut targets, ..
            } => {
                for tgt in targets.all_targets_mut() {
                    *tgt = self.map_block(*tgt);
                }
            }
            TerminatorKind::Drop {
                ref mut target,
                ref mut unwind,
                ..
            }
            | TerminatorKind::Assert {
                ref mut target,
                ref mut unwind,
                ..
            } => {
                *target = self.map_block(*target);
                *unwind = self.map_unwind(*unwind);
            }
            TerminatorKind::Call {
                ref mut target,
                ref mut unwind,
                ..
            } => {
                if let Some(tgt) = target.as_mut() {
                    *tgt = self.map_block(*tgt);
                }
                *unwind = self.map_unwind(*unwind);
            }
            TerminatorKind::Return => {
                terminator.kind = self
                    .return_block
                    .map_or(TerminatorKind::Unreachable, |target| TerminatorKind::Goto {
                        target,
                    });
            }
            TerminatorKind::UnwindResume => {
                terminator.kind = match self.cleanup_block {
                    UnwindAction::Cleanup(target) => TerminatorKind::Goto { target },
                    UnwindAction::Continue => TerminatorKind::UnwindResume,
                    UnwindAction::Unreachable => TerminatorKind::Unreachable,
                    UnwindAction::Terminate(reason) => TerminatorKind::UnwindTerminate(reason),
                };
            }
            TerminatorKind::UnwindTerminate(_)
            | TerminatorKind::Unreachable
            | TerminatorKind::TailCall { .. }
            | TerminatorKind::Yield { .. }
            | TerminatorKind::CoroutineDrop
            | TerminatorKind::FalseEdge { .. }
            | TerminatorKind::FalseUnwind { .. }
            | TerminatorKind::InlineAsm { .. } => {}
        }
    }
}
