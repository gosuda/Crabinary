//! Block terminator projection (jumps, switches, returns, unwind and call dispatch).

use instance::mir::{BlockId, SourceLoc, Statement};
use instance::terminator::{SwitchCase, Terminator, TerminatorKind, UnwindAction};
use rustc_attr_ir::lang_items::LangItem;
use rustc_middle::mir;
use rustc_middle::ty::Instance;

use super::ProjectionError;
use super::call::{CallInput, lower_call};
use super::drop_assert::{AssertSite, DropSite, lower_assert, lower_drop};
use super::function::FnLowerer;
use super::mir::lower_operand;

/// Lowers one MIR [`mir::Terminator`] into a B5 [`Terminator`], appending helper statements/blocks.
pub(super) fn lower_terminator<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    term: &mir::Terminator<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<Terminator, ProjectionError> {
    let loc = cx.loc(term.source_info)?;
    let kind = match try_lower_jump_terminator(cx, term)? {
        Some(jump) => jump,
        None => lower_action_terminator(cx, loc, term, out)?,
    };
    Ok(Terminator { loc, kind })
}

fn try_lower_jump_terminator<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    term: &mir::Terminator<'tcx>,
) -> Result<Option<TerminatorKind>, ProjectionError> {
    match &term.kind {
        mir::TerminatorKind::Goto { target, .. } => {
            Ok(Some(TerminatorKind::Goto(block_id(*target))))
        }
        mir::TerminatorKind::SwitchInt { discr, targets } => {
            lower_switch(cx, discr, targets).map(Some)
        }
        mir::TerminatorKind::Return => Ok(Some(TerminatorKind::Return)),
        mir::TerminatorKind::Unreachable => Ok(Some(TerminatorKind::Unreachable)),
        mir::TerminatorKind::UnwindResume => Ok(Some(TerminatorKind::Resume)),
        mir::TerminatorKind::UnwindTerminate(reason) => {
            require_lang_symbol(cx, reason.lang_item(), term.source_info.span)
                .map(|sym| Some(TerminatorKind::Abort(sym)))
        }
        _ => Ok(None),
    }
}

fn lower_action_terminator<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    loc: SourceLoc,
    term: &mir::Terminator<'tcx>,
    out: &mut Vec<Statement>,
) -> Result<TerminatorKind, ProjectionError> {
    match &term.kind {
        mir::TerminatorKind::Drop {
            place,
            target,
            unwind,
            drop,
            ..
        } => {
            let site = DropSite {
                loc,
                info: term.source_info,
                place: *place,
                target: *target,
                unwind: *unwind,
            };
            lower_drop(cx, &site, *drop, out)
        }
        mir::TerminatorKind::Assert {
            cond,
            expected,
            msg,
            target,
            unwind,
        } => {
            let site = AssertSite {
                loc,
                info: term.source_info,
                cond,
                expected: *expected,
                msg,
                target: *target,
                unwind: *unwind,
            };
            lower_assert(cx, &site)
        }
        mir::TerminatorKind::Call {
            func,
            args,
            destination,
            target,
            unwind,
            ..
        } => {
            let input = CallInput {
                loc,
                info: term.source_info,
                func,
                args,
                destination: *destination,
                target: *target,
                unwind: *unwind,
            };
            lower_call(cx, &input, out)
        }
        mir::TerminatorKind::InlineAsm { .. } => Err(ProjectionError::construct(
            "inline-asm",
            "inline assembly terminator cannot project to B5",
        )),
        other => Err(ProjectionError::unknown(format!(
            "unsupported MIR terminator {other:?}"
        ))),
    }
}

pub(super) fn block_id(bb: mir::BasicBlock) -> BlockId {
    BlockId(bb.as_u32())
}

pub(super) fn lower_unwind(
    cx: &mut FnLowerer<'_, '_>,
    unwind: mir::UnwindAction,
    span: rustc_span::Span,
) -> Result<UnwindAction, ProjectionError> {
    match unwind {
        mir::UnwindAction::Continue => Ok(UnwindAction::Continue),
        mir::UnwindAction::Unreachable => Ok(UnwindAction::Unreachable),
        mir::UnwindAction::Cleanup(bb) => Ok(UnwindAction::Cleanup(block_id(bb))),
        mir::UnwindAction::Terminate(reason) => {
            require_lang_symbol(cx, reason.lang_item(), span).map(UnwindAction::Terminate)
        }
    }
}

pub(super) fn require_lang_symbol(
    cx: &mut FnLowerer<'_, '_>,
    item: LangItem,
    span: rustc_span::Span,
) -> Result<instance::body::SymbolId, ProjectionError> {
    let def_id = cx.tables.tcx.require_lang_item(item, span);
    let inst = Instance::mono(cx.tables.tcx, def_id);
    cx.tables.intern_function_symbol(inst)
}

fn lower_switch<'tcx>(
    cx: &mut FnLowerer<'_, 'tcx>,
    discr: &mir::Operand<'tcx>,
    targets: &mir::SwitchTargets,
) -> Result<TerminatorKind, ProjectionError> {
    let value = lower_operand(cx, discr)?;
    let cases = targets
        .iter()
        .map(|(bits, target)| SwitchCase {
            value: bits,
            target: block_id(target),
        })
        .collect();
    Ok(TerminatorKind::Switch {
        value,
        cases,
        otherwise: block_id(targets.otherwise()),
    })
}
