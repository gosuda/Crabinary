//! Backend selection and driver callbacks for the adapter (S1 task 8, D8, D22, D24, D51).

use std::sync::{Arc, Mutex};

use instance::callback::VerifyRequest;
use rustc_codegen_ssa::traits::CodegenBackend;
use rustc_driver::Compilation;
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_session::EarlySession;
use rustc_target::spec::PanicStrategy;

use crate::entry::{CallbackReply, HostCallbacks};
use crate::product::{
    ProductCodegenBackend, RecordingFileLoader, SharedObservedSources, SharedPrepared,
    compile_product_unit, new_observed_sources, register_unit_outputs_only, remove_aborted_outputs,
    verify_reference_unit_grants,
};

type SharedLane = Arc<std::sync::atomic::AtomicU8>;

struct SessionSelect {
    host: Option<HostCallbacks>,
    args: Vec<String>,
    forced: bool,
    active: SharedLane,
    prepared: SharedPrepared,
    observed: SharedObservedSources,
}

/// The generation lane selected before analysis (D24).
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum BackendKind {
    /// The product generator runs.
    Product,
    /// The pinned LLVM backend runs.
    Reference,
}

impl BackendKind {
    /// The lane with byte value 0 for `Product` and 1 for `Reference`.
    #[must_use]
    pub fn from_lane_byte(lane: u8) -> Option<BackendKind> {
        match lane {
            0 => Some(BackendKind::Product),
            1 => Some(BackendKind::Reference),
            _ => None,
        }
    }

    const fn lane_byte(self) -> u8 {
        match self {
            BackendKind::Product => 0,
            BackendKind::Reference => 1,
        }
    }
}

/// Whether a product backend is available in this build.
#[must_use]
pub const fn product_backend_available() -> bool {
    true
}

/// The reference backend for a session, from the pinned loader (D22).
#[must_use]
pub fn reference_backend(sess: &EarlySession) -> Box<dyn CodegenBackend> {
    let early_dcx = rustc_session::EarlyDiagCtxt::new(sess.opts.error_format);
    rustc_interface::util::get_codegen_backend(
        &early_dcx,
        &sess.opts.sysroot,
        sess.opts.unstable_opts.codegen_backend.as_deref(),
        &sess.target,
    )
}

/// The backend the hook creates for one lane without an attached role callback table.
#[must_use]
pub fn make_codegen_backend(kind: BackendKind, sess: &EarlySession) -> Box<dyn CodegenBackend> {
    match kind {
        BackendKind::Product => Box::new(ProductCodegenBackend::new(
            reference_backend(sess),
            None,
            Vec::new(),
            Arc::new(Mutex::new(None)),
            new_observed_sources(),
        )),
        BackendKind::Reference => reference_backend(sess),
    }
}

/// Applies the lane to a compiler config without an attached role callback table.
pub fn apply_config(kind: BackendKind, config: &mut Config) {
    if kind == BackendKind::Product {
        config.make_codegen_backend = Some(Box::new(move |sess| make_codegen_backend(kind, sess)));
    }
}

/// The adapter callbacks driving lane selection, forced temp retention and pre-link product generation.
pub struct AdapterCallbacks {
    kind: BackendKind,
    active_kind: SharedLane,
    host: Option<HostCallbacks>,
    args: Vec<String>,
    forced: bool,
    prepared: SharedPrepared,
    observed: SharedObservedSources,
    aborted: bool,
}

impl AdapterCallbacks {
    /// Callbacks for one generation lane without a role callback table.
    #[must_use]
    pub fn new(kind: BackendKind) -> AdapterCallbacks {
        AdapterCallbacks {
            kind,
            active_kind: Arc::new(std::sync::atomic::AtomicU8::new(kind.lane_byte())),
            host: None,
            args: Vec::new(),
            forced: false,
            prepared: Arc::new(Mutex::new(None)),
            observed: new_observed_sources(),
            aborted: false,
        }
    }

    /// Callbacks wired to the live role [`HostCallbacks`] table and finalized CLI `args`.
    #[must_use]
    pub fn with_host(
        kind: BackendKind,
        host: HostCallbacks,
        args: Vec<String>,
        forced: bool,
    ) -> AdapterCallbacks {
        AdapterCallbacks {
            kind,
            active_kind: Arc::new(std::sync::atomic::AtomicU8::new(kind.lane_byte())),
            host: Some(host),
            args,
            forced,
            prepared: Arc::new(Mutex::new(None)),
            observed: new_observed_sources(),
            aborted: false,
        }
    }

    /// The lane these callbacks select.
    #[must_use]
    pub fn kind(&self) -> BackendKind {
        let raw = self.active_kind.load(std::sync::atomic::Ordering::Relaxed);
        BackendKind::from_lane_byte(raw).unwrap_or(self.kind)
    }

    /// Whether `ProductCode` aborted cleanly after reporting a capability miss or callback failure.
    #[must_use]
    pub fn aborted(&self) -> bool {
        self.aborted
    }
}

impl rustc_driver::Callbacks for AdapterCallbacks {
    fn config(&mut self, config: &mut Config) {
        configure_adapter(self, config);
    }

    fn after_analysis(&mut self, _compiler: &Compiler, tcx: TyCtxt<'_>) -> Compilation {
        run_after_analysis(self, tcx)
    }
}

fn configure_adapter(state: &AdapterCallbacks, config: &mut Config) {
    if state.forced {
        config.opts.cg.save_temps = true;
    }
    if state.host.is_some() {
        config.file_loader = Some(Box::new(RecordingFileLoader::new(Arc::clone(
            &state.observed,
        ))));
    }
    if state.kind == BackendKind::Product {
        let sel = SessionSelect {
            host: state.host,
            args: state.args.clone(),
            forced: state.forced,
            active: Arc::clone(&state.active_kind),
            prepared: Arc::clone(&state.prepared),
            observed: Arc::clone(&state.observed),
        };
        config.make_codegen_backend = Some(Box::new(move |sess| select_backend(sess, sel)));
    }
}

fn select_backend(sess: &EarlySession, sel: SessionSelect) -> Box<dyn CodegenBackend> {
    let strategy = sess.opts.cg.panic.unwrap_or(sess.target.panic_strategy);
    if !sel.forced
        && strategy == PanicStrategy::Unwind
        && let Some(cb) = sel.host
        && !matches!(
            cb.verify(&VerifyRequest::PreclassifyUnwind.encode_bytes()),
            CallbackReply::Ok(_)
        )
    {
        sel.active.store(
            BackendKind::Reference.lane_byte(),
            std::sync::atomic::Ordering::Relaxed,
        );
        return reference_backend(sess);
    }
    Box::new(ProductCodegenBackend::new(
        reference_backend(sess),
        sel.host,
        sel.args,
        sel.prepared,
        sel.observed,
    ))
}

fn run_after_analysis(state: &mut AdapterCallbacks, tcx: TyCtxt<'_>) -> Compilation {
    let Some(host) = state.host else {
        return Compilation::Continue;
    };
    if tcx.sess.dcx().has_errors_or_delayed_bugs().is_some() {
        return Compilation::Continue;
    }
    if state.kind() == BackendKind::Reference {
        return after_reference_analysis(state, tcx, host);
    }
    if !tcx.sess.opts.output_types.should_codegen() {
        return after_metadata_only_analysis(state, tcx, host);
    }
    after_product_codegen_analysis(state, tcx, host)
}

fn after_reference_analysis(
    state: &mut AdapterCallbacks,
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
) -> Compilation {
    if state.forced && tcx.sess.opts.output_types.should_codegen() {
        if verify_reference_unit_grants(tcx, host, &state.args, &state.observed).is_err() {
            remove_aborted_outputs(tcx);
            state.aborted = true;
            return Compilation::Stop;
        }
        return Compilation::Continue;
    }
    if register_unit_outputs_only(tcx, host, &state.observed).is_err() {
        remove_aborted_outputs(tcx);
        state.aborted = true;
        return Compilation::Stop;
    }
    Compilation::Continue
}

fn after_metadata_only_analysis(
    state: &mut AdapterCallbacks,
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
) -> Compilation {
    if register_unit_outputs_only(tcx, host, &state.observed).is_err() {
        remove_aborted_outputs(tcx);
        state.aborted = true;
        return Compilation::Stop;
    }
    Compilation::Continue
}

fn after_product_codegen_analysis(
    state: &mut AdapterCallbacks,
    tcx: TyCtxt<'_>,
    host: HostCallbacks,
) -> Compilation {
    if let Ok(unit) = compile_product_unit(tcx, host, &state.args, &state.observed) {
        *state
            .prepared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(unit);
        Compilation::Continue
    } else {
        remove_aborted_outputs(tcx);
        state.aborted = true;
        Compilation::Stop
    }
}
