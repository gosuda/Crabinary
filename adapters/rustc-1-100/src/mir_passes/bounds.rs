use std::collections::{BTreeSet, HashMap, HashSet, VecDeque};

use rustc_index::Idx;
use rustc_middle::mir::{
    BasicBlock, BinOp, Body, Const, Local, Operand, Rvalue, StatementKind, TerminatorKind, UnOp,
};
use rustc_middle::ty;

use super::{LocalUses, cfg};

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
enum ValueKey {
    Local(Local),
    SliceLen(Local),
    ConstBits(u128),
}

#[derive(Clone, Copy, PartialEq, Eq, Hash)]
struct CmpPredicate {
    op: BinOp,
    lhs: ValueKey,
    rhs: ValueKey,
}

impl CmpPredicate {
    fn flipped(self) -> Option<Self> {
        let neg_op = match self.op {
            BinOp::Eq => BinOp::Ne,
            BinOp::Ne => BinOp::Eq,
            BinOp::Lt => BinOp::Ge,
            BinOp::Le => BinOp::Gt,
            BinOp::Gt => BinOp::Le,
            BinOp::Ge => BinOp::Lt,
            _ => return None,
        };
        Some(Self {
            op: neg_op,
            lhs: self.lhs,
            rhs: self.rhs,
        })
    }

    fn mentions_local(self, local: Local) -> bool {
        matches!(self.lhs, ValueKey::Local(l) | ValueKey::SliceLen(l) if l == local)
            || matches!(self.rhs, ValueKey::Local(l) | ValueKey::SliceLen(l) if l == local)
    }
}

struct ProvenCheck {
    source_bb: BasicBlock,
    entry_bb: BasicBlock,
    pred: CmpPredicate,
}

pub(super) fn run_pass_d_duplicate_bounds_checks(
    tcx: rustc_middle::ty::TyCtxt<'_>,
    body: &mut Body<'_>,
    uses: &LocalUses,
) -> bool {
    super::observe::entry(tcx, body, "D");
    let block_count = body.basic_blocks.len();
    let escaping: HashSet<Local> = uses
        .0
        .iter_enumerated()
        .filter_map(|(local, usage)| {
            (usage.address_or_projection
                || usage.writes + usize::from(local.index() <= body.arg_count) > 1)
                .then_some(local)
        })
        .collect();
    let block_writes = collect_block_writes(body);
    let preds_map = cfg::collect_predecessors(body);
    let block_cmps: Vec<HashMap<Local, CmpPredicate>> = (0..block_count)
        .map(|idx| extract_block_cmp_defs(body, BasicBlock::new(idx), &escaping))
        .collect();

    let proven_checks = collect_proven_dominator_checks(body, &preds_map, &block_cmps);
    if proven_checks.is_empty() {
        return false;
    }

    let dominators = body.basic_blocks.dominators();
    let mut updates: Vec<(BasicBlock, BasicBlock)> = Vec::new();

    for (bb_idx, cmps) in block_cmps.iter().enumerate() {
        let bb = BasicBlock::new(bb_idx);
        let TerminatorKind::Assert {
            cond,
            expected,
            target,
            ..
        } = &body.basic_blocks[bb].terminator().kind
        else {
            continue;
        };
        let (Operand::Copy(cond_place) | Operand::Move(cond_place)) = cond else {
            continue;
        };
        if !cond_place.projection.is_empty() {
            continue;
        }
        let Some(raw_pred) = cmps.get(&cond_place.local).copied() else {
            continue;
        };
        let needed_pred = if *expected {
            raw_pred
        } else {
            let Some(flipped) = raw_pred.flipped() else {
                continue;
            };
            flipped
        };

        for check in &proven_checks {
            if check.pred != needed_pred || check.source_bb == bb {
                continue;
            }
            if !dominators.dominates(check.entry_bb, bb) {
                continue;
            }
            if is_predicate_unmodified_between(
                check.entry_bb,
                bb,
                needed_pred,
                &block_writes,
                &preds_map,
            ) {
                updates.push((bb, *target));
                break;
            }
        }
    }

    let changed = !updates.is_empty();
    for (bb, target) in updates {
        if let Some(term) = body.basic_blocks_mut()[bb].terminator.as_mut() {
            term.kind = TerminatorKind::Goto { target };
        }
    }
    changed
}

fn collect_block_writes(body: &Body<'_>) -> Vec<HashSet<Local>> {
    body.basic_blocks
        .iter()
        .map(|bb| {
            let mut written = HashSet::new();
            for stmt in &bb.statements {
                if let StatementKind::Assign(assign) = &stmt.kind {
                    written.insert(assign.0.local);
                }
            }
            if let TerminatorKind::Call { destination, .. } = bb.terminator().kind {
                written.insert(destination.local);
            }
            written
        })
        .collect()
}

fn extract_block_cmp_defs(
    body: &Body<'_>,
    bb: BasicBlock,
    escaping: &HashSet<Local>,
) -> HashMap<Local, CmpPredicate> {
    let mut len_aliases: HashMap<Local, ValueKey> = HashMap::new();
    let mut cmps: HashMap<Local, CmpPredicate> = HashMap::new();

    for stmt in &body.basic_blocks[bb].statements {
        let StatementKind::Assign(assign) = &stmt.kind else {
            continue;
        };
        if !assign.0.projection.is_empty() {
            continue;
        }
        let dst = assign.0.local;
        if escaping.contains(&dst) {
            continue;
        }
        match &assign.1 {
            Rvalue::UnaryOp(UnOp::PtrMetadata, Operand::Copy(place) | Operand::Move(place))
                if place.projection.is_empty() && !escaping.contains(&place.local) =>
            {
                len_aliases.insert(dst, ValueKey::SliceLen(place.local));
            }
            Rvalue::Use(Operand::Copy(p) | Operand::Move(p), _) if p.projection.is_empty() => {
                if let Some(&vk) = len_aliases.get(&p.local) {
                    len_aliases.insert(dst, vk);
                } else if !escaping.contains(&p.local) {
                    len_aliases.insert(dst, ValueKey::Local(p.local));
                }
            }
            Rvalue::BinaryOp(op, pair)
                if matches!(body.local_decls[dst].ty.kind(), ty::Bool)
                    && matches!(&pair.0, Operand::Copy(p) | Operand::Move(p) if body.local_decls[p.local].ty.is_integral())
                    && matches!(
                        op,
                        BinOp::Eq | BinOp::Ne | BinOp::Lt | BinOp::Le | BinOp::Gt | BinOp::Ge
                    ) =>
            {
                if let (Some(lhs), Some(rhs)) = (
                    operand_to_value_key(&pair.0, &len_aliases, escaping),
                    operand_to_value_key(&pair.1, &len_aliases, escaping),
                ) {
                    cmps.insert(dst, CmpPredicate { op: *op, lhs, rhs });
                }
            }
            _ => {}
        }
    }
    cmps
}

fn operand_to_value_key(
    op: &Operand<'_>,
    aliases: &HashMap<Local, ValueKey>,
    escaping: &HashSet<Local>,
) -> Option<ValueKey> {
    match op {
        Operand::Copy(place) | Operand::Move(place) if place.projection.is_empty() => {
            if let Some(&vk) = aliases.get(&place.local) {
                Some(vk)
            } else if !escaping.contains(&place.local) {
                Some(ValueKey::Local(place.local))
            } else {
                None
            }
        }
        Operand::Constant(c) => match c.const_ {
            Const::Val(val, _) => val
                .try_to_scalar_int()
                .map(|s| ValueKey::ConstBits(s.to_bits(s.size()))),
            _ => None,
        },
        _ => None,
    }
}

fn collect_proven_dominator_checks(
    body: &Body<'_>,
    preds_map: &[Vec<BasicBlock>],
    block_cmps: &[HashMap<Local, CmpPredicate>],
) -> Vec<ProvenCheck> {
    let mut proven = Vec::new();
    for (idx, bb_data) in body.basic_blocks.iter_enumerated() {
        let cmps = &block_cmps[idx.index()];
        match &bb_data.terminator().kind {
            TerminatorKind::Assert {
                cond,
                expected,
                target,
                ..
            } if preds_map[target.index()].len() == 1 => {
                if let Operand::Copy(p) | Operand::Move(p) = cond
                    && p.projection.is_empty()
                    && let Some(&pred) = cmps.get(&p.local)
                    && let Some(effective) = if *expected {
                        Some(pred)
                    } else {
                        pred.flipped()
                    }
                {
                    proven.push(ProvenCheck {
                        source_bb: idx,
                        entry_bb: *target,
                        pred: effective,
                    });
                }
            }
            TerminatorKind::SwitchInt { discr, targets } => {
                if let Operand::Copy(p) | Operand::Move(p) = discr
                    && p.projection.is_empty()
                    && let Some(&pred) = cmps.get(&p.local)
                    && let Some((val, branch_bb)) = targets.iter().next()
                    && targets.iter().count() == 1
                {
                    let other_bb = targets.otherwise();
                    if preds_map[branch_bb.index()].len() == 1 {
                        let effective = if val == 0 { pred.flipped() } else { Some(pred) };
                        if let Some(eff) = effective {
                            proven.push(ProvenCheck {
                                source_bb: idx,
                                entry_bb: branch_bb,
                                pred: eff,
                            });
                        }
                    }
                    if preds_map[other_bb.index()].len() == 1 {
                        let effective = if val == 0 { Some(pred) } else { pred.flipped() };
                        if let Some(eff) = effective {
                            proven.push(ProvenCheck {
                                source_bb: idx,
                                entry_bb: other_bb,
                                pred: eff,
                            });
                        }
                    }
                }
            }
            _ => {}
        }
    }
    proven
}

fn is_predicate_unmodified_between(
    entry_bb: BasicBlock,
    use_bb: BasicBlock,
    pred: CmpPredicate,
    block_writes: &[HashSet<Local>],
    preds_map: &[Vec<BasicBlock>],
) -> bool {
    let mut back_reachable = BTreeSet::new();
    let mut queue = VecDeque::new();
    back_reachable.insert(use_bb);
    queue.push_back(use_bb);

    while let Some(cur) = queue.pop_front() {
        if cur == entry_bb {
            continue;
        }
        for &p in &preds_map[cur.index()] {
            if back_reachable.insert(p) {
                queue.push_back(p);
            }
        }
    }

    for bb in back_reachable {
        for &written in &block_writes[bb.index()] {
            if pred.mentions_local(written) {
                return false;
            }
        }
    }
    true
}
