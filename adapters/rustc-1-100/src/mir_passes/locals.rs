use std::collections::HashMap;

use rustc_middle::mir::visit::{MutVisitor, PlaceContext};
use rustc_middle::mir::{
    BasicBlock, Body, Const, Local, LocalDecl, Location, Operand, Place, Rvalue, Statement,
    StatementKind, TerminatorKind,
};
use rustc_middle::ty::TyCtxt;

use super::{LocalUses, cfg};

pub(super) fn run_pass_a_cleanup(tcx: TyCtxt<'_>, body: &mut Body<'_>, uses: &LocalUses) -> bool {
    super::observe::entry(tcx, body, "A");
    let mut changed = false;
    let order = body.basic_blocks.reverse_postorder().to_vec();
    for bb in order {
        let block = &mut body.basic_blocks.as_mut_preserves_cfg()[bb];
        for index in 1..block.statements.len() {
            let (left, right) = block.statements.split_at_mut(index);
            let previous = &mut left[index - 1];
            let Some((dst, src, moved)) = extract_simple_local_copy(&previous.kind) else {
                continue;
            };
            let usage = &uses.0[dst];
            let ty = body.local_decls[dst].ty;
            if dst.index() <= body.arg_count
                || src.local == dst
                || !src.projection.is_empty()
                || usage.debug
                || usage.address_or_projection
                || usage.reads != 1
                || usage.writes != 1
                || !previous.debuginfos.is_empty()
                || !(ty.is_integral() || ty.is_bool())
            {
                continue;
            }
            if replace_operand_local_in_stmt(&mut right[0], dst, src, moved) {
                previous.kind = StatementKind::Nop;
                changed = true;
            }
        }
        changed |= simplify_constant_branch_in_block(body, bb, uses);
    }
    cfg::prune_unreachable_blocks(body) || changed
}

fn extract_simple_local_copy<'tcx>(
    kind: &StatementKind<'tcx>,
) -> Option<(Local, Place<'tcx>, bool)> {
    let StatementKind::Assign(assign) = kind else {
        return None;
    };
    let (dst, Rvalue::Use(op, _)) = &**assign else {
        return None;
    };
    let dst_local = dst.as_local()?;
    match op {
        Operand::Copy(src) => Some((dst_local, *src, false)),
        Operand::Move(src) => Some((dst_local, *src, true)),
        Operand::Constant(_) | Operand::RuntimeChecks(_) => None,
    }
}

fn replace_operand_local_in_stmt<'tcx>(
    stmt: &mut Statement<'tcx>,
    dst_local: Local,
    src_place: Place<'tcx>,
    is_move: bool,
) -> bool {
    let StatementKind::Assign(assign) = &mut stmt.kind else {
        return false;
    };
    if assign.0.local == dst_local {
        return false;
    }
    let mut replaced = 0_usize;
    replace_in_rvalue(&mut assign.1, dst_local, src_place, is_move, &mut replaced);
    replaced == 1
}

fn replace_in_rvalue<'tcx>(
    rvalue: &mut Rvalue<'tcx>,
    dst_local: Local,
    src_place: Place<'tcx>,
    is_move: bool,
    replaced: &mut usize,
) {
    match rvalue {
        Rvalue::Use(op, _)
        | Rvalue::UnaryOp(_, op)
        | Rvalue::Cast(_, op, _)
        | Rvalue::Repeat(op, _)
        | Rvalue::WrapUnsafeBinder(op, _) => {
            replace_in_operand(op, dst_local, src_place, is_move, replaced);
        }
        Rvalue::BinaryOp(_, pair) => {
            replace_in_operand(&mut pair.0, dst_local, src_place, is_move, replaced);
            replace_in_operand(&mut pair.1, dst_local, src_place, is_move, replaced);
        }
        Rvalue::Aggregate(_, ops) => {
            for op in ops.iter_mut() {
                replace_in_operand(op, dst_local, src_place, is_move, replaced);
            }
        }
        _ => {}
    }
}

fn replace_in_operand<'tcx>(
    op: &mut Operand<'tcx>,
    dst_local: Local,
    src_place: Place<'tcx>,
    is_move: bool,
    replaced: &mut usize,
) {
    let was_move = matches!(op, Operand::Move(_));
    if let Operand::Copy(place) | Operand::Move(place) = op
        && place.local == dst_local
        && place.projection.is_empty()
    {
        *op = if is_move || was_move {
            Operand::Move(src_place)
        } else {
            Operand::Copy(src_place)
        };
        *replaced += 1;
    }
}

fn simplify_constant_branch_in_block(
    body: &mut Body<'_>,
    bb: BasicBlock,
    uses: &LocalUses,
) -> bool {
    let block = &body.basic_blocks[bb];
    let TerminatorKind::SwitchInt { discr, targets } = &block.terminator().kind else {
        return false;
    };
    let operand = match discr {
        Operand::Copy(place) | Operand::Move(place)
            if place.projection.is_empty() && !uses.0[place.local].address_or_projection =>
        {
            let Some(Statement {
                kind: StatementKind::Assign(assign),
                ..
            }) = block.statements.last()
            else {
                return false;
            };
            if assign.0 != *place {
                return false;
            }
            let Rvalue::Use(source, _) = &assign.1 else {
                return false;
            };
            source
        }
        other => other,
    };
    let Operand::Constant(value) = operand else {
        return false;
    };
    let Const::Val(scalar, _) = value.const_ else {
        return false;
    };
    let Some(bits) = scalar.try_to_scalar_int() else {
        return false;
    };
    let target = targets.target_for_value(bits.to_bits(bits.size()));
    body.basic_blocks_mut()[bb].terminator_mut().kind = TerminatorKind::Goto { target };
    true
}

struct Versions<'tcx> {
    tcx: TyCtxt<'tcx>,
    current: HashMap<Local, Local>,
}

impl<'tcx> MutVisitor<'tcx> for Versions<'tcx> {
    fn tcx(&self) -> TyCtxt<'tcx> {
        self.tcx
    }
    fn visit_local(&mut self, local: &mut Local, context: PlaceContext, _: Location) {
        if context.is_storage_marker() {
            self.current.remove(local);
        }
        if context.is_use()
            && !context.is_mutating_use()
            && let Some(replacement) = self.current.get(local)
        {
            *local = *replacement;
        }
    }
}

pub(super) fn run_pass_c_scalar_promotion<'tcx>(
    tcx: TyCtxt<'tcx>,
    body: &mut Body<'tcx>,
    uses: &LocalUses,
) -> bool {
    super::observe::entry(tcx, body, "C");
    let eligible = |local: Local| {
        let usage = &uses.0[local];
        local.index() > body.arg_count
            && !usage.address_or_projection
            && !usage.debug
            && usage.writes > 1
    };
    let mut versions = Versions {
        tcx,
        current: HashMap::new(),
    };
    let mut last = HashMap::new();
    let mut changed = false;
    for (bb, block) in body
        .basic_blocks
        .as_mut_preserves_cfg()
        .iter_enumerated_mut()
    {
        last.clear();
        for (idx, stmt) in block.statements.iter().enumerate() {
            if let StatementKind::Assign(assign) = &stmt.kind
                && let Some(dst) = assign.0.as_local()
                && eligible(dst)
            {
                let ty = body.local_decls[dst].ty;
                if ty.is_integral() || ty.is_bool() {
                    last.insert(dst, idx);
                }
            }
        }
        if last.is_empty() {
            continue;
        }
        versions.current.clear();
        for (idx, stmt) in block.statements.iter_mut().enumerate() {
            versions.visit_statement(
                stmt,
                Location {
                    block: bb,
                    statement_index: idx,
                },
            );
            let StatementKind::Assign(assign) = &mut stmt.kind else {
                continue;
            };
            let Some(dst) = assign.0.as_local() else {
                continue;
            };
            let Some(&final_store) = last.get(&dst) else {
                continue;
            };
            if idx == final_store {
                versions.current.remove(&dst);
                continue;
            }
            let decl = LocalDecl::new(body.local_decls[dst].ty, stmt.source_info.span);
            let version = body.local_decls.push(decl);
            assign.0 = version.into();
            versions.current.insert(dst, version);
            changed = true;
        }
    }
    changed
}
