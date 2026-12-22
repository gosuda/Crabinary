//! Post-borrowck MIR optimization Passes A through E (`SPEC.md` 5.1, 5.2, `I08`).

use std::cell::RefCell;
use std::sync::OnceLock;
use std::sync::atomic::{AtomicBool, AtomicU8, Ordering};

use crabinary_engine::adapter::{CodegenPath, PassMask};
use rustc_attr_ir::OptimizeAttr;
use rustc_hir::def_id::{DefId, LocalDefId};
use rustc_index::IndexVec;
use rustc_middle::mir::visit::{
    MutatingUseContext, NonMutatingUseContext, NonUseContext, PlaceContext, Visitor,
};
use rustc_middle::mir::{
    Body, Local, Location, START_BLOCK, SourceScope, UnwindAction, VarDebugInfoContents,
};
use rustc_middle::ty::TyCtxt;
use rustc_middle::util::Providers;
use rustc_session::Session;
use rustc_session::config::{OptLevel, Options};

mod bounds;
mod cfg;
mod inlining;
mod locals;
pub(crate) mod observe;
mod queries;
pub(crate) use queries::QuerySession;

type UpstreamOptimizedMirFn = for<'tcx> fn(TyCtxt<'tcx>, LocalDefId) -> &'tcx Body<'tcx>;

static UPSTREAM_OPTIMIZED_MIR: OnceLock<UpstreamOptimizedMirFn> = OnceLock::new();
static DEV_POLICY_ACTIVE: AtomicBool = AtomicBool::new(false);
static ACTIVE_PASS_MASK: AtomicU8 = AtomicU8::new(0);
#[cfg(test)]
static FORCE_DEBUG_GUARD_FAILURE: AtomicBool = AtomicBool::new(false);
#[cfg(test)]
static REJECTED_EDIT: AtomicBool = AtomicBool::new(false);

thread_local! {
    static ACTIVE_MIR_STACK: RefCell<Vec<DefId>> = const { RefCell::new(Vec::new()) };
}

/// RAII scope activating Crabinary post-borrowck MIR passes for the current compilation.
pub struct ActiveMirPolicyGuard {
    was_active: bool,
    saved_mask: u8,
}

impl ActiveMirPolicyGuard {
    /// Activates the given [`CodegenPath`] for `Providers::optimized_mir` queries.
    #[must_use]
    pub fn enter(codegen_path: CodegenPath) -> Self {
        let (active, mask) = match codegen_path {
            CodegenPath::DevPolicy { passes, .. } => (true, passes.bits()),
            CodegenPath::Reference(_) => (false, 0),
        };
        let was_active = DEV_POLICY_ACTIVE.swap(active, Ordering::SeqCst);
        let saved_mask = ACTIVE_PASS_MASK.swap(mask, Ordering::SeqCst);
        Self {
            was_active,
            saved_mask,
        }
    }
}

impl Drop for ActiveMirPolicyGuard {
    fn drop(&mut self) {
        DEV_POLICY_ACTIVE.store(self.was_active, Ordering::SeqCst);
        ACTIVE_PASS_MASK.store(self.saved_mask, Ordering::SeqCst);
    }
}

struct ActiveDefStackGuard;

impl ActiveDefStackGuard {
    fn try_push(def_id: DefId) -> Option<Self> {
        ACTIVE_MIR_STACK.with(|stack| {
            let mut guard = stack.borrow_mut();
            if guard.contains(&def_id) {
                return None;
            }
            guard.push(def_id);
            Some(Self)
        })
    }
}

impl Drop for ActiveDefStackGuard {
    fn drop(&mut self) {
        ACTIVE_MIR_STACK.with(|stack| {
            let _ = stack.borrow_mut().pop();
        });
    }
}

/// Pins `rustc_session` options required by Section 5.1 / Pass E when `DevPolicy` is active.
pub fn apply_dev_policy_session_pins(opts: &mut Options, mask: PassMask) {
    if mask.contains(PassMask::PASS_E) {
        opts.optimize = OptLevel::Less;
        opts.cg.no_prepopulate_passes = true;
        opts.unstable_opts.mir_opt_level = Some(1);
        opts.unstable_opts.cross_crate_inline_threshold =
            rustc_session::config::InliningThreshold::Never;
    }
}

/// Installs the `Providers::optimized_mir` hook after capturing upstream `optimized_mir`.
pub fn override_queries(_: &Session, providers: &mut Providers) {
    let current = providers.queries.optimized_mir;
    if current as usize != crabinary_optimized_mir as *const () as usize {
        let _ = UPSTREAM_OPTIMIZED_MIR.set(current);
    }
    providers.queries.optimized_mir = crabinary_optimized_mir;
}

#[cfg(test)]
pub(crate) static LAST_OBSERVED_MIR_OPT_LEVEL: std::sync::atomic::AtomicUsize =
    std::sync::atomic::AtomicUsize::new(usize::MAX);

fn crabinary_optimized_mir(tcx: TyCtxt<'_>, did: LocalDefId) -> &Body<'_> {
    let upstream = UPSTREAM_OPTIMIZED_MIR.get().copied();
    let base_body = match upstream {
        Some(orig) => orig(tcx, did),
        None => tcx.dcx().fatal("missing upstream optimized MIR provider"),
    };

    if !DEV_POLICY_ACTIVE.load(Ordering::SeqCst) {
        return base_body;
    }
    let Some(passes) = PassMask::from_bits(ACTIVE_PASS_MASK.load(Ordering::SeqCst)) else {
        return base_body;
    };
    if passes.is_empty() {
        return base_body;
    }

    let def_id = did.to_def_id();
    if !matches!(
        tcx.def_kind(def_id),
        rustc_hir::def::DefKind::Fn
            | rustc_hir::def::DefKind::AssocFn
            | rustc_hir::def::DefKind::Closure
    ) || tcx.is_constructor(def_id)
        || tcx.is_coroutine(def_id)
        || base_body.tainted_by_errors.is_some()
        || tcx.codegen_fn_attrs(def_id).optimize == OptimizeAttr::DoNotOptimize
    {
        return base_body;
    }

    let Some(_stack_guard) = ActiveDefStackGuard::try_push(def_id) else {
        return base_body;
    };

    let mut body = base_body.clone();
    let changed = run_dev_passes(tcx, did, &mut body, passes);

    #[cfg(test)]
    let forced = force_debug_guard_failure(&mut body);
    #[cfg(not(test))]
    let forced = false;

    if !changed && !forced {
        return base_body;
    }
    if !valid_graph(&body) || !var_debug_info_is_complete(base_body, &body) {
        #[cfg(test)]
        if forced && changed {
            REJECTED_EDIT.store(true, Ordering::SeqCst);
        }
        return base_body;
    }

    tcx.arena.alloc(body)
}

#[cfg(test)]
fn force_debug_guard_failure(body: &mut Body<'_>) -> bool {
    if FORCE_DEBUG_GUARD_FAILURE.load(Ordering::SeqCst) && !body.var_debug_info.is_empty() {
        body.var_debug_info.clear();
        return true;
    }
    false
}

fn run_dev_passes<'tcx>(
    tcx: TyCtxt<'tcx>,
    did: LocalDefId,
    body: &mut Body<'tcx>,
    passes: PassMask,
) -> bool {
    let record = |letter: &'static str, edited: bool| {
        observe::pass(
            tcx,
            did,
            &observe::PassEvent {
                letter,
                mask: passes,
                changed: edited,
            },
        );
    };
    let mut changed = false;
    if passes.contains(PassMask::PASS_B) {
        let edited = inlining::run_pass_b_inlining(tcx, body);
        record("B", edited);
        changed |= edited;
    }
    let mut uses = None;
    if passes.contains(PassMask::PASS_A) {
        let facts = queries::local_uses(tcx, did, body);
        let edited = locals::run_pass_a_cleanup(tcx, body, &facts);
        record("A", edited);
        changed |= edited;
        if !edited {
            uses = Some(facts);
        }
    }
    if passes.contains(PassMask::PASS_C) {
        let facts = uses.get_or_insert_with(|| LocalUses::analyze(body));
        let edited = locals::run_pass_c_scalar_promotion(tcx, body, facts);
        record("C", edited);
        if edited {
            changed = true;
            uses = None;
        }
    }
    if passes.contains(PassMask::PASS_D) && body.basic_blocks.len() > 1 {
        let facts = uses.get_or_insert_with(|| LocalUses::analyze(body));
        let edited = bounds::run_pass_d_duplicate_bounds_checks(tcx, body, facts);
        record("D", edited);
        changed |= edited;
    }
    if passes.contains(PassMask::PASS_E) {
        let edited = cfg::run_pass_e_branch_cleanup(tcx, body);
        record("E", edited);
        changed |= edited;
    }
    changed
}

struct ValidGraph {
    locals: usize,
    scopes: usize,
    valid: bool,
}

impl Visitor<'_> for ValidGraph {
    fn visit_local(&mut self, local: Local, _: PlaceContext, _: Location) {
        self.valid &= local.index() < self.locals;
    }

    fn visit_source_scope(&mut self, scope: SourceScope) {
        self.valid &= scope.index() < self.scopes;
    }
}

fn valid_graph(body: &Body<'_>) -> bool {
    let mut check = ValidGraph {
        locals: body.local_decls.len(),
        scopes: body.source_scopes.len(),
        valid: true,
    };
    check.visit_body(body);
    check.valid
        && body.basic_blocks.iter().all(|block| {
            let Some(term) = &block.terminator else {
                return false;
            };
            let cleanup = match term.unwind() {
                Some(UnwindAction::Cleanup(bb)) => Some(*bb),
                _ => None,
            };
            term.successors().all(|target| {
                target != START_BLOCK
                    && body.basic_blocks.get(target).is_some_and(|next| {
                        next.is_cleanup == (block.is_cleanup || Some(target) == cleanup)
                    })
            })
        })
}

fn var_debug_info_is_complete<'tcx>(reference: &Body<'tcx>, candidate: &Body<'tcx>) -> bool {
    candidate.var_debug_info.len() >= reference.var_debug_info.len()
        && reference
            .var_debug_info
            .iter()
            .zip(&candidate.var_debug_info)
            .all(|(before, after)| {
                before.name == after.name
                    && before.argument_index == after.argument_index
                    && before.source_info == after.source_info
                    && match (&before.value, &after.value) {
                        (VarDebugInfoContents::Place(a), VarDebugInfoContents::Place(b)) => a == b,
                        (VarDebugInfoContents::Const(a), VarDebugInfoContents::Const(b)) => {
                            a.const_ == b.const_
                        }
                        _ => false,
                    }
            })
}

#[derive(Clone, Default)]
struct LocalUsage {
    reads: usize,
    writes: usize,
    address_or_projection: bool,
    debug: bool,
}

struct LocalUses(IndexVec<Local, LocalUsage>);

impl Visitor<'_> for LocalUses {
    fn visit_local(&mut self, local: Local, context: PlaceContext, _: Location) {
        let usage = &mut self.0[local];
        match context {
            PlaceContext::NonMutatingUse(
                NonMutatingUseContext::Copy | NonMutatingUseContext::Move,
            ) => usage.reads += 1,
            PlaceContext::MutatingUse(MutatingUseContext::Store) => usage.writes += 1,
            PlaceContext::NonUse(NonUseContext::VarDebugInfo) => usage.debug = true,
            PlaceContext::NonUse(_) => (),
            _ => usage.address_or_projection = true,
        }
    }
}

impl LocalUses {
    fn analyze(body: &Body<'_>) -> Self {
        let mut uses = Self(IndexVec::from_elem_n(
            LocalUsage::default(),
            body.local_decls.len(),
        ));
        uses.visit_body(body);
        uses
    }
}

#[cfg(test)]
mod tests;
