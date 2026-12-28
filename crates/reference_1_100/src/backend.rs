//! Backend selection and driver callbacks for the adapter (S1 task 8, D8, D22, D24, D51).

use std::sync::atomic::{AtomicU8, Ordering};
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
    ProductCodegenBackend, RecordingFileLoader, SharedObservedSources, SharedPrepared, UnitSession,
    new_observed_sources, prepare_unit, register_unit_outputs_only, remove_aborted_outputs,
};

struct SessionSelect {
    host: HostCallbacks,
    forced: bool,
    active: Arc<AtomicU8>,
    prepared: SharedPrepared,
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

/// The adapter callbacks driving lane selection, forced temp retention and pre-link product generation.
pub struct AdapterCallbacks {
    kind: BackendKind,
    active_kind: Arc<AtomicU8>,
    host: HostCallbacks,
    args: Vec<String>,
    forced: bool,
    prepared: SharedPrepared,
    observed: SharedObservedSources,
    aborted: bool,
}

impl AdapterCallbacks {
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
            active_kind: Arc::new(AtomicU8::new(kind.lane_byte())),
            host,
            args,
            forced,
            prepared: Arc::new(Mutex::new(None)),
            observed: new_observed_sources(),
            aborted: false,
        }
    }

    /// Reads the lane published by the preanalysis backend selector.
    #[must_use]
    pub fn kind(&self) -> BackendKind {
        BackendKind::from_lane_byte(self.active_kind.load(Ordering::Acquire)).unwrap_or(self.kind)
    }

    /// Whether the attempt aborted after reporting a capability miss or callback failure.
    #[must_use]
    pub fn aborted(&self) -> bool {
        self.aborted
    }
}

impl rustc_driver::Callbacks for AdapterCallbacks {
    fn config(&mut self, config: &mut Config) {
        rustc_driver::Callbacks::config(&mut rustc_driver::TimePassesCallbacks::default(), config);
        if self.forced {
            config.opts.cg.save_temps = true;
        }
        config.file_loader = Some(Box::new(RecordingFileLoader::new(Arc::clone(
            &self.observed,
        ))));
        if self.kind == BackendKind::Product {
            let sel = SessionSelect {
                host: self.host,
                forced: self.forced,
                active: Arc::clone(&self.active_kind),
                prepared: Arc::clone(&self.prepared),
            };
            config.make_codegen_backend = Some(Box::new(move |sess| select_backend(sess, sel)));
        }
    }

    fn after_analysis(&mut self, _compiler: &Compiler, tcx: TyCtxt<'_>) -> Compilation {
        if tcx.sess.dcx().has_errors_or_delayed_bugs().is_some() {
            return Compilation::Continue;
        }
        if run_after_analysis(self, tcx).is_ok() {
            return Compilation::Continue;
        }
        remove_aborted_outputs(tcx);
        self.aborted = true;
        Compilation::Stop
    }
}

fn select_backend(sess: &EarlySession, sel: SessionSelect) -> Box<dyn CodegenBackend> {
    let strategy = sess.opts.cg.panic.unwrap_or(sess.target.panic_strategy);
    if !sel.forced
        && sess.opts.output_types.should_codegen()
        && strategy == PanicStrategy::Unwind
        && !matches!(
            sel.host
                .verify(&VerifyRequest::PreclassifyUnwind.encode_bytes()),
            CallbackReply::Ok(_)
        )
    {
        sel.active
            .store(BackendKind::Reference.lane_byte(), Ordering::Release);
        return reference_backend(sess);
    }
    Box::new(ProductCodegenBackend::new(
        reference_backend(sess),
        sel.prepared,
    ))
}

fn run_after_analysis(
    state: &mut AdapterCallbacks,
    tcx: TyCtxt<'_>,
) -> Result<(), crate::product::ProductAbort> {
    let kind = state.kind();
    if !tcx.sess.opts.output_types.should_codegen()
        || (kind == BackendKind::Reference && !state.forced)
    {
        return register_unit_outputs_only(tcx, state.host, &state.observed);
    }
    let session = UnitSession {
        tcx,
        host: state.host,
        observed: &state.observed,
        forced: state.forced,
    };
    let args = std::mem::take(&mut state.args);
    if let Some(unit) = prepare_unit(session, kind, args)? {
        *state
            .prepared
            .lock()
            .unwrap_or_else(std::sync::PoisonError::into_inner) = Some(unit);
    }
    Ok(())
}
