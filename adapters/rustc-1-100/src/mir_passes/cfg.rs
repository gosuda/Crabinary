use std::collections::VecDeque;

use rustc_index::{Idx, IndexVec};
use rustc_middle::mir::{BasicBlock, Body, START_BLOCK, Terminator, TerminatorKind};

pub(super) fn prune_unreachable_blocks(body: &mut Body<'_>) -> bool {
    let total = body.basic_blocks.len();
    if total <= 1 {
        return false;
    }

    let mut visited = vec![false; total];
    let mut queue = VecDeque::new();
    visited[START_BLOCK.index()] = true;
    queue.push_back(START_BLOCK);

    while let Some(bb) = queue.pop_front() {
        for succ in body.basic_blocks[bb].terminator().successors() {
            if !visited[succ.index()] {
                visited[succ.index()] = true;
                queue.push_back(succ);
            }
        }
    }

    if visited.iter().all(|&seen| seen) {
        return false;
    }

    let mut remap: IndexVec<BasicBlock, Option<BasicBlock>> = IndexVec::from_elem_n(None, total);
    let mut next_idx = 0_usize;
    for (idx, &seen) in visited.iter().enumerate() {
        if seen {
            remap[BasicBlock::new(idx)] = Some(BasicBlock::new(next_idx));
            next_idx += 1;
        }
    }

    let blocks = body.basic_blocks_mut();
    let mut keep_idx = 0_usize;
    blocks.raw.retain(|_| {
        let keep = visited[keep_idx];
        keep_idx += 1;
        keep
    });

    for bb_data in blocks.iter_mut() {
        if let Some(term) = bb_data.terminator.as_mut() {
            remap_terminator_targets(term, &remap);
        }
    }
    true
}

fn remap_terminator_targets(
    term: &mut Terminator<'_>,
    remap: &IndexVec<BasicBlock, Option<BasicBlock>>,
) {
    term.successors_mut(|target| {
        if let Some(index) = remap[*target] {
            *target = index;
        }
    });
}

pub(super) fn collect_predecessors(body: &Body<'_>) -> Vec<Vec<BasicBlock>> {
    let mut preds = vec![Vec::new(); body.basic_blocks.len()];
    for (idx, bb_data) in body.basic_blocks.iter_enumerated() {
        for succ in bb_data.terminator().successors() {
            preds[succ.index()].push(idx);
        }
    }
    preds
}

pub(super) fn run_pass_e_branch_cleanup(
    tcx: rustc_middle::ty::TyCtxt<'_>,
    body: &mut Body<'_>,
) -> bool {
    super::observe::entry(tcx, body, "E");
    let mut changed = prune_unreachable_blocks(body);
    let block_count = body.basic_blocks.len();
    let preds = collect_predecessors(body);

    for idx in 0..block_count {
        let bb = BasicBlock::new(idx);
        let TerminatorKind::Goto { target, .. } = body.basic_blocks[bb].terminator().kind else {
            continue;
        };
        if target != bb
            && target != START_BLOCK
            && preds[target.index()].len() == 1
            && body.basic_blocks[bb].after_last_stmt_debuginfos.is_empty()
            && body.basic_blocks[target]
                .after_last_stmt_debuginfos
                .is_empty()
            && body.basic_blocks[bb].is_cleanup == body.basic_blocks[target].is_cleanup
            && !matches!(
                body.basic_blocks[target].terminator().kind,
                TerminatorKind::Unreachable
            )
        {
            let mut target_stmts = std::mem::take(&mut body.basic_blocks_mut()[target].statements);
            let target_term = body.basic_blocks_mut()[target].terminator.take();
            body.basic_blocks_mut()[bb]
                .statements
                .append(&mut target_stmts);
            body.basic_blocks_mut()[bb].terminator = target_term;
            body.basic_blocks_mut()[target].terminator = Some(Terminator {
                source_info: body.basic_blocks[bb].terminator().source_info,
                kind: TerminatorKind::Unreachable,
                attributes: std::iter::empty().collect(),
            });
            changed = true;
        }
    }

    if changed {
        prune_unreachable_blocks(body);
    }
    changed
}
