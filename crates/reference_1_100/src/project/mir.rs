//! MIR projection from pinned rustc MIR to the B5 body form.

use rustc_middle::mir::{
    AssertMessage, BasicBlock, Body as MirBody, ConstOperand, Operand as MirOperand,
    Statement as MirStatement, StatementKind as MirStatementKind, SwitchTargets,
    Terminator as MirTerminator, TerminatorKind as MirTerminatorKind,
    UnwindAction as MirUnwindAction, UnwindTerminateReason,
};
use rustc_span::Span;

use instance::body::SymbolKind;
use instance::layout::LayoutId;
use instance::mir::{Block, BlockId, LocalId, Operand, SourceLoc, Statement, StatementKind};
use instance::terminator::{SwitchCase, Terminator, TerminatorKind, UnwindAction};

mod assert;
mod call;
mod callee;
mod coercion;
mod coroutine;
mod dispatch;
mod drop_term;
mod place;
mod value;
use self::place::variant_u32;
use super::Projection;
use super::error::ProjectError;

pub(super) fn narrow_u32(value: usize) -> Result<u32, ProjectError> {
    u32::try_from(value).map_err(|_| ProjectError::Unsupported("index above u32"))
}

pub(super) fn block_id(block: rustc_middle::mir::BasicBlock) -> Result<BlockId, ProjectError> {
    Ok(BlockId(narrow_u32(block.as_usize())?))
}

pub(super) fn push_local(
    locals: &mut Vec<LayoutId>,
    layout: LayoutId,
) -> Result<u32, ProjectError> {
    let index = narrow_u32(locals.len())?;
    locals.push(layout);
    Ok(index)
}

struct AssertTerm<'a, 'tcx> {
    cond: &'a MirOperand<'tcx>,
    expected: bool,
    msg: &'a AssertMessage<'tcx>,
    target: &'a BasicBlock,
    unwind: &'a MirUnwindAction,
    info: rustc_middle::mir::SourceInfo,
    loc: SourceLoc,
}

struct BlockContext<'a> {
    locals: &'a mut Vec<LayoutId>,
    panic_local: LocalId,
    pending_blocks: Vec<Block>,
    next_block_id: u32,
    caller: Option<LocalId>,
    cleanup: bool,
    live: bool,
}

impl BlockContext<'_> {
    /// Appends a block after the MIR blocks.
    fn push_block(&mut self, block: Block) -> Result<BlockId, ProjectError> {
        let id = BlockId(self.next_block_id);
        self.next_block_id = self
            .next_block_id
            .checked_add(1)
            .ok_or(ProjectError::Unsupported("too many blocks"))?;
        self.pending_blocks.push(block);
        Ok(id)
    }
}

impl<'tcx> Projection<'tcx> {
    pub(super) fn convert_code(
        &mut self,
        tables: &mut super::Tables,
        instance: rustc_middle::ty::Instance<'tcx>,
        body: &MirBody<'tcx>,
        caller: Option<LocalId>,
    ) -> Result<(Vec<LayoutId>, u32, Vec<Block>), ProjectError> {
        let mut locals = Vec::with_capacity(body.local_decls.len());
        for decl in &body.local_decls {
            locals.push(self.layout_id(&mut tables.layouts, decl.ty)?);
        }
        let panic_layout = self.layout_id(&mut tables.layouts, self.tcx.types.never)?;
        let panic_index = push_local(&mut locals, panic_layout)?;
        let arg_count = narrow_u32(body.arg_count)?;
        let mut context = BlockContext {
            locals: &mut locals,
            panic_local: LocalId(panic_index),
            pending_blocks: Vec::new(),
            next_block_id: narrow_u32(body.basic_blocks.len())?,
            caller,
            cleanup: false,
            live: true,
        };
        let mut blocks = Vec::with_capacity(body.basic_blocks.len());
        let reachable =
            rustc_middle::mir::traversal::mono_reachable_as_bitset(body, self.tcx, instance);
        for (index, block) in body.basic_blocks.iter_enumerated() {
            context.live = reachable.contains(index);
            let converted = self
                .block(tables, body, block, &mut context)
                .inspect_err(|_| self.record_assembly(body, reachable.iter()))?;
            blocks.push(converted);
        }
        blocks.extend(context.pending_blocks);
        Ok((locals, arg_count, blocks))
    }

    /// A block that no monomorphization of this body reaches. The reference
    /// collector skips its callees, so none of its content is projected.
    fn unreachable_block(
        &mut self,
        tables: &mut super::Tables,
        block: &rustc_middle::mir::BasicBlockData<'tcx>,
    ) -> Result<Block, ProjectError> {
        let span = block.terminator().source_info.span;
        Ok(Block {
            statements: Vec::new(),
            terminator: Terminator {
                loc: self.source_loc(tables, span)?,
                kind: TerminatorKind::Unreachable,
            },
            cleanup: block.is_cleanup,
        })
    }

    fn block(
        &mut self,
        tables: &mut super::Tables,
        body: &MirBody<'tcx>,
        block: &rustc_middle::mir::BasicBlockData<'tcx>,
        context: &mut BlockContext<'_>,
    ) -> Result<Block, ProjectError> {
        if !context.live {
            return self.unreachable_block(tables, block);
        }
        let mut statements = Vec::with_capacity(block.statements.len());
        for statement in &block.statements {
            self.push_statement(tables, body, statement, &mut statements)?;
        }
        let terminator = block
            .terminator
            .as_ref()
            .ok_or(ProjectError::Unsupported("missing MIR terminator"))?;
        context.cleanup = block.is_cleanup;
        let (prefix, terminator) = self.block_terminator(tables, body, terminator, context)?;
        statements.extend(prefix);
        Ok(Block {
            statements,
            terminator,
            cleanup: block.is_cleanup,
        })
    }

    fn block_terminator(
        &mut self,
        tables: &mut super::Tables,
        body: &MirBody<'tcx>,
        terminator: &MirTerminator<'tcx>,
        context: &mut BlockContext<'_>,
    ) -> Result<(Vec<Statement>, Terminator), ProjectError> {
        match &terminator.kind {
            MirTerminatorKind::Drop { .. } => {
                self.drop_terminator(tables, body, terminator, context)
            }
            MirTerminatorKind::Call { .. } => {
                self.call_terminator(tables, body, terminator, context)
            }
            _ => Ok((
                Vec::new(),
                self.terminator(tables, body, terminator, context)?,
            )),
        }
    }

    pub(super) fn source_loc(
        &mut self,
        tables: &mut super::Tables,
        span: Span,
    ) -> Result<SourceLoc, ProjectError> {
        let loc = self.tcx.sess.source_map().lookup_char_pos(span.lo());
        let name = loc
            .file
            .name
            .prefer_remapped_unconditionally()
            .to_string_lossy()
            .into_owned();
        let file = if let Some(index) = tables.files.iter().position(|item| *item == name) {
            narrow_u32(index)?
        } else {
            tables.files.push(name);
            narrow_u32(tables.files.len() - 1)?
        };
        let line = narrow_u32(loc.line)?;
        let column = narrow_u32(loc.col_display + 1)?;
        Ok(SourceLoc { file, line, column })
    }

    fn statement(
        &mut self,
        tables: &mut super::Tables,
        body: &MirBody<'tcx>,
        statement: &MirStatement<'tcx>,
    ) -> Result<Option<Statement>, ProjectError> {
        let loc = self.source_loc(tables, statement.source_info.span)?;
        let kind = match &statement.kind {
            MirStatementKind::Assign(assign) => {
                let (place, rvalue) = &**assign;
                StatementKind::Assign {
                    place: self.place(tables, body, place)?,
                    value: self.rvalue(tables, body, rvalue)?,
                }
            }
            MirStatementKind::SetDiscriminant {
                place,
                variant_index,
            } => StatementKind::SetDiscriminant {
                place: self.place(tables, body, place)?,
                variant: variant_u32(*variant_index),
            },
            MirStatementKind::Intrinsic(intrinsic) => {
                return self.intrinsic_statement(tables, body, intrinsic, loc);
            }
            MirStatementKind::Nop
            | MirStatementKind::StorageLive(_)
            | MirStatementKind::StorageDead(_)
            | MirStatementKind::FakeRead(_)
            | MirStatementKind::PlaceMention(_)
            | MirStatementKind::AscribeUserType(_, _)
            | MirStatementKind::Coverage(_)
            | MirStatementKind::ConstEvalCounter
            | MirStatementKind::BackwardIncompatibleDropHint { .. } => return Ok(None),
        };
        Ok(Some(Statement { loc, kind }))
    }

    fn intrinsic_statement(
        &mut self,
        tables: &mut super::Tables,
        body: &MirBody<'tcx>,
        intrinsic: &rustc_middle::mir::NonDivergingIntrinsic<'tcx>,
        loc: SourceLoc,
    ) -> Result<Option<Statement>, ProjectError> {
        match intrinsic {
            rustc_middle::mir::NonDivergingIntrinsic::Assume(operand) => Ok(Some(Statement {
                loc,
                kind: StatementKind::Assume(self.operand(tables, body, operand)?),
            })),
            rustc_middle::mir::NonDivergingIntrinsic::CopyNonOverlapping(copy) => {
                Ok(Some(Statement {
                    loc,
                    kind: StatementKind::CopyNonOverlapping {
                        source: self.operand(tables, body, &copy.src)?,
                        destination: self.operand(tables, body, &copy.dst)?,
                        count: self.operand(tables, body, &copy.count)?,
                    },
                }))
            }
        }
    }

    pub(super) fn operand(
        &mut self,
        tables: &mut super::Tables,
        body: &MirBody<'tcx>,
        operand: &MirOperand<'tcx>,
    ) -> Result<Operand, ProjectError> {
        match operand {
            MirOperand::Copy(place) => Ok(Operand::Copy(self.place(tables, body, place)?)),
            MirOperand::Move(place) => Ok(Operand::Move(self.place(tables, body, place)?)),
            MirOperand::Constant(constant) => {
                Ok(Operand::Constant(self.const_id(tables, constant)?))
            }
            MirOperand::RuntimeChecks(checks) => {
                let value = checks.value(self.tcx.sess);
                Ok(Operand::Constant(self.bool_constant(tables, value)?))
            }
        }
    }

    fn const_id(
        &mut self,
        tables: &mut super::Tables,
        constant: &ConstOperand<'tcx>,
    ) -> Result<instance::constant::ConstId, ProjectError> {
        self.constant_id(tables, constant.const_)
    }

    fn terminator(
        &mut self,
        tables: &mut super::Tables,
        body: &MirBody<'tcx>,
        terminator: &MirTerminator<'tcx>,
        context: &mut BlockContext<'_>,
    ) -> Result<Terminator, ProjectError> {
        let loc = self.source_loc(tables, terminator.source_info.span)?;
        if let MirTerminatorKind::Assert {
            cond,
            expected,
            msg,
            target,
            unwind,
        } = &terminator.kind
        {
            let term = AssertTerm {
                cond,
                expected: *expected,
                msg,
                target,
                unwind,
                info: terminator.source_info,
                loc,
            };
            return self.assert_terminator(tables, body, &term, context);
        }
        let kind = self.terminator_kind(tables, body, &terminator.kind)?;
        Ok(Terminator { loc, kind })
    }

    fn terminator_kind(
        &mut self,
        tables: &mut super::Tables,
        body: &MirBody<'tcx>,
        kind: &MirTerminatorKind<'tcx>,
    ) -> Result<TerminatorKind, ProjectError> {
        match kind {
            MirTerminatorKind::Goto { target } => Ok(TerminatorKind::Goto(block_id(*target)?)),
            MirTerminatorKind::SwitchInt { discr, targets } => {
                self.switch(tables, body, discr, targets)
            }
            MirTerminatorKind::UnwindResume => Ok(TerminatorKind::Resume),
            MirTerminatorKind::Return => Ok(TerminatorKind::Return),
            MirTerminatorKind::Unreachable => Ok(TerminatorKind::Unreachable),
            MirTerminatorKind::FalseEdge { real_target, .. }
            | MirTerminatorKind::FalseUnwind { real_target, .. } => {
                Ok(TerminatorKind::Goto(block_id(*real_target)?))
            }
            other => self.special_terminator_kind(tables, other),
        }
    }

    fn switch(
        &mut self,
        tables: &mut super::Tables,
        body: &MirBody<'tcx>,
        discr: &MirOperand<'tcx>,
        targets: &SwitchTargets,
    ) -> Result<TerminatorKind, ProjectError> {
        let value = self.operand(tables, body, discr)?;
        let mut cases = Vec::new();
        for (value, target) in targets.iter() {
            cases.push(SwitchCase {
                value,
                target: block_id(target)?,
            });
        }
        Ok(TerminatorKind::Switch {
            value,
            cases,
            otherwise: block_id(targets.otherwise())?,
        })
    }

    pub(super) fn unwind_action(
        &self,
        tables: &mut super::Tables,
        action: MirUnwindAction,
    ) -> Result<UnwindAction, ProjectError> {
        match action {
            MirUnwindAction::Continue => Ok(UnwindAction::Continue),
            MirUnwindAction::Unreachable => Ok(UnwindAction::Unreachable),
            MirUnwindAction::Cleanup(block) => Ok(UnwindAction::Cleanup(block_id(block)?)),
            MirUnwindAction::Terminate(reason) => {
                Ok(UnwindAction::Terminate(Projection::symbol_id(
                    tables,
                    self.terminate_symbol(reason),
                    SymbolKind::Function,
                    false,
                )))
            }
        }
    }

    fn terminate_symbol(&self, reason: UnwindTerminateReason) -> String {
        let def_id = self
            .tcx
            .require_lang_item(reason.lang_item(), rustc_span::DUMMY_SP);
        let instance = rustc_middle::ty::Instance::mono(self.tcx, def_id);
        self.tcx.symbol_name(instance).name.to_owned()
    }
}
