use rustc_abi::ExternAbi;
use rustc_attr_ir::{InlineAttr, OptimizeAttr};
use rustc_hir::def_id::DefId;
use rustc_index::Idx;
use rustc_middle::middle::codegen_fn_attrs::CodegenFnAttrFlags;
use rustc_middle::mir::{
    BasicBlock, Body, Operand, Place, SourceInfo, StatementKind, TerminatorKind,
};
use rustc_middle::ty::{self, EarlyBinder, Instance, InstanceKind, TyCtxt, TypingEnv};

use super::ACTIVE_MIR_STACK;

mod integrate;

const MAX_INLINE_NON_DEBUG_STMTS: usize = 12;
const MAX_INLINE_DEPTH: usize = 2;
const MAX_CALLER_GROWTH_CAP: usize = 64;

fn count_non_debug_statements(body: &Body<'_>) -> usize {
    body.basic_blocks
        .iter()
        .map(|bb| {
            bb.statements
                .iter()
                .filter(|stmt| !is_debug_or_lifetime_stmt(&stmt.kind))
                .count()
        })
        .sum()
}

const fn is_debug_or_lifetime_stmt(kind: &StatementKind<'_>) -> bool {
    matches!(
        kind,
        StatementKind::StorageLive(_)
            | StatementKind::StorageDead(_)
            | StatementKind::Nop
            | StatementKind::PlaceMention(_)
            | StatementKind::FakeRead(_)
            | StatementKind::AscribeUserType(..)
            | StatementKind::Coverage(_)
    )
}

struct InlineCandidate<'tcx> {
    block: BasicBlock,
    callee: Instance<'tcx>,
    callee_body: Body<'tcx>,
    source_info: SourceInfo,
    stmt_cost: usize,
    sort_key: (u32, u32, u64),
}

pub(super) fn run_pass_b_inlining<'tcx>(tcx: TyCtxt<'tcx>, host_body: &mut Body<'tcx>) -> bool {
    super::observe::entry(tcx, host_body, "B");
    let host_def_id = host_body.source.def_id();
    if !tcx.hir_body_owner_kind(host_def_id).is_fn_or_closure()
        || host_body
            .source_scopes
            .iter()
            .any(|scope| scope.inlined.is_some())
    {
        return false;
    }

    let n_initial = count_non_debug_statements(host_body);
    let max_growth = ((n_initial.saturating_mul(15)) / 100)
        .saturating_add(8)
        .min(MAX_CALLER_GROWTH_CAP);
    let mut total_added = 0_usize;
    let mut any_inlined = false;
    let typing_env = host_body.typing_env(tcx);

    let mut worklist = vec![(0..host_body.basic_blocks.len(), 0, vec![host_def_id])];

    while let Some((blocks, depth, history)) = worklist.pop() {
        if depth >= MAX_INLINE_DEPTH {
            continue;
        }
        let mut candidates = Vec::new();
        for bb in blocks.map(BasicBlock::new) {
            if host_body[bb].is_cleanup {
                continue;
            }
            if let Some(cand) = probe_inline_candidate(tcx, host_body, typing_env, bb, &history) {
                candidates.push(cand);
            }
        }
        candidates.sort_by_key(|c| c.sort_key);

        for cand in candidates {
            if total_added.saturating_add(cand.stmt_cost) > max_growth {
                continue;
            }
            if !matches!(
                host_body[cand.block].terminator().kind,
                TerminatorKind::Call { .. }
            ) {
                continue;
            }
            let target_def_id = cand.callee.def_id();
            let old_len = host_body.basic_blocks.len();
            integrate::inline_callee_into_caller(
                tcx,
                host_body,
                cand.block,
                cand.callee,
                cand.source_info,
                cand.callee_body,
            );
            total_added = total_added.saturating_add(cand.stmt_cost);
            any_inlined = true;
            let new_blocks = old_len..host_body.basic_blocks.len();
            if depth + 1 < MAX_INLINE_DEPTH && !new_blocks.is_empty() {
                let mut next_history = history.clone();
                next_history.push(target_def_id);
                worklist.push((new_blocks, depth + 1, next_history));
            }
        }
    }

    any_inlined
}

fn probe_inline_candidate<'tcx>(
    tcx: TyCtxt<'tcx>,
    host_body: &Body<'tcx>,
    typing_env: TypingEnv<'tcx>,
    bb: BasicBlock,
    history: &[DefId],
) -> Option<InlineCandidate<'tcx>> {
    let terminator = host_body[bb].terminator();
    let TerminatorKind::Call {
        func,
        args,
        destination,
        fn_span,
        ..
    } = &terminator.kind
    else {
        return None;
    };

    let func_ty = func.ty(host_body, tcx);
    let ty::FnDef(def_id, raw_args) = *func_ty.kind() else {
        return None;
    };
    let norm_args = tcx
        .try_normalize_erasing_regions(typing_env, ty::Unnormalized::new_wip(raw_args))
        .ok()?
        .no_bound_vars()?;
    let callee = Instance::try_resolve(tcx, typing_env, def_id, norm_args)
        .ok()
        .flatten()?;
    if !matches!(callee.def, InstanceKind::Item(_)) {
        return None;
    }

    let target_def_id = callee.def_id();
    if history.contains(&target_def_id)
        || tcx.is_constructor(target_def_id)
        || tcx.is_coroutine(target_def_id)
        || !tcx.is_mir_available(target_def_id)
    {
        return None;
    }

    if !is_callee_inline_eligible(
        tcx,
        host_body,
        callee,
        def_id,
        norm_args,
        args,
        *destination,
    ) {
        return None;
    }

    let host_def_id = host_body.source.def_id();
    if let (Some(caller_local), Some(callee_local)) =
        (host_def_id.as_local(), target_def_id.as_local())
        && tcx
            .mir_callgraph_cyclic(caller_local)
            .is_none_or(|cyclic| cyclic.contains(&callee_local))
    {
        return None;
    }

    if ACTIVE_MIR_STACK.with(|stack| stack.borrow().contains(&target_def_id)) {
        return None;
    }

    let raw_callee_body = tcx.optimized_mir(target_def_id);
    if raw_callee_body.tainted_by_errors.is_some() || !callee_body_is_safe(raw_callee_body) {
        return None;
    }
    let statements = count_non_debug_statements(raw_callee_body);
    let stmt_cost = statements.saturating_add(args.len()).saturating_add(1);
    if statements > MAX_INLINE_NON_DEBUG_STMTS {
        return None;
    }

    let instantiated =
        EarlyBinder::bind(tcx, raw_callee_body.clone()).instantiate(tcx, callee.args);
    let inlined_body = tcx
        .try_normalize_erasing_regions(typing_env, instantiated)
        .ok()?;
    if !check_call_types(
        tcx,
        typing_env,
        host_body,
        &inlined_body,
        args,
        *destination,
    ) {
        return None;
    }

    let source_info = SourceInfo {
        span: *fn_span,
        ..terminator.source_info
    };
    let sort_key = make_inline_sort_key(tcx, target_def_id, source_info);

    Some(InlineCandidate {
        block: bb,
        callee,
        callee_body: inlined_body,
        source_info,
        stmt_cost,
        sort_key,
    })
}

fn make_inline_sort_key(
    tcx: TyCtxt<'_>,
    target_def_id: DefId,
    source_info: SourceInfo,
) -> (u32, u32, u64) {
    let dph_bytes = tcx.def_path_hash(target_def_id).0.to_le_bytes();
    let dph_lo = u64::from_le_bytes([
        dph_bytes[0],
        dph_bytes[1],
        dph_bytes[2],
        dph_bytes[3],
        dph_bytes[4],
        dph_bytes[5],
        dph_bytes[6],
        dph_bytes[7],
    ]);
    (source_info.span.lo().0, source_info.span.hi().0, dph_lo)
}

fn is_callee_inline_eligible<'tcx>(
    tcx: TyCtxt<'tcx>,
    host_body: &Body<'tcx>,
    callee: Instance<'tcx>,
    def_id: DefId,
    norm_args: ty::GenericArgsRef<'tcx>,
    args: &[rustc_span::Spanned<Operand<'tcx>>],
    destination: Place<'tcx>,
) -> bool {
    let target_def_id = callee.def_id();
    let target_attrs = tcx.codegen_instance_attrs(callee.def);
    if matches!(target_attrs.inline, InlineAttr::Never)
        || matches!(target_attrs.optimize, OptimizeAttr::DoNotOptimize)
        || target_attrs.flags.contains(CodegenFnAttrFlags::COLD)
        || target_attrs.flags.contains(CodegenFnAttrFlags::NAKED)
    {
        return false;
    }

    if !target_def_id.is_local()
        && !matches!(
            target_attrs.inline,
            InlineAttr::Hint | InlineAttr::Always | InlineAttr::Force { .. }
        )
        && callee.args.non_erasable_generics().next().is_none()
        && !tcx.cross_crate_inlinable(target_def_id)
    {
        return false;
    }

    let host_attrs = tcx.codegen_fn_attrs(host_body.source.def_id());
    if target_attrs.sanitizers != host_attrs.sanitizers
        || (target_attrs.instruction_set.is_some()
            && target_attrs.instruction_set != host_attrs.instruction_set)
        || target_attrs
            .target_features
            .iter()
            .map(|f| f.name)
            .ne(host_attrs.target_features.iter().map(|f| f.name))
    {
        return false;
    }

    let fn_sig = tcx
        .fn_sig(def_id)
        .instantiate(tcx, norm_args)
        .skip_norm_wip();
    if fn_sig.abi() != ExternAbi::Rust
        || fn_sig.c_variadic()
        || target_attrs.contains_extern_indicator()
        || target_attrs.optimize != host_attrs.optimize
    {
        return false;
    }

    let typing_env = host_body.typing_env(tcx);
    if !destination
        .ty(&host_body.local_decls, tcx)
        .ty
        .is_sized(tcx, typing_env)
    {
        return false;
    }
    for arg in args {
        if !arg
            .node
            .ty(&host_body.local_decls, tcx)
            .is_sized(tcx, typing_env)
        {
            return false;
        }
    }
    true
}

fn callee_body_is_safe(body: &Body<'_>) -> bool {
    body.basic_blocks.len() <= MAX_INLINE_NON_DEBUG_STMTS
        && !body
            .source_scopes
            .iter()
            .any(|scope| scope.inlined.is_some())
        && !body.basic_blocks.iter().any(|bb| {
            matches!(
                bb.terminator().kind,
                TerminatorKind::TailCall { .. }
                    | TerminatorKind::Yield { .. }
                    | TerminatorKind::CoroutineDrop
                    | TerminatorKind::InlineAsm { .. }
                    | TerminatorKind::FalseEdge { .. }
                    | TerminatorKind::FalseUnwind { .. }
            )
        })
}

fn check_call_types<'tcx>(
    tcx: TyCtxt<'tcx>,
    typing_env: TypingEnv<'tcx>,
    host_body: &Body<'tcx>,
    inlined_body: &Body<'tcx>,
    args: &[rustc_span::Spanned<Operand<'tcx>>],
    destination: Place<'tcx>,
) -> bool {
    if args.len() != inlined_body.arg_count {
        return false;
    }
    let dest_ty = destination.ty(&host_body.local_decls, tcx).ty;
    if inlined_body.return_ty() != dest_ty {
        return false;
    }
    for (arg, input) in args.iter().zip(inlined_body.args_iter()) {
        let arg_ty = arg.node.ty(&host_body.local_decls, tcx);
        let input_ty = inlined_body.local_decls[input].ty;
        if arg_ty != input_ty || !arg_ty.is_sized(tcx, typing_env) {
            return false;
        }
    }
    true
}
