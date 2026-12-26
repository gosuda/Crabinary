//! Backend selection and driver callbacks for the adapter (S1 task 8, D8, D22, D24, D51).

use std::sync::{Arc, Mutex};

use rustc_codegen_ssa::traits::CodegenBackend;
use rustc_driver::Compilation;
use rustc_interface::interface::{Compiler, Config};
use rustc_middle::ty::TyCtxt;
use rustc_session::EarlySession;

use crate::entry::HostCallbacks;
use crate::product::{
    ProductCodegenBackend, SharedPrepared, compile_product_unit, register_unit_outputs_only,
    remove_aborted_outputs,
};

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
            None,
            Vec::new(),
            Arc::new(Mutex::new(None)),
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
    host: Option<HostCallbacks>,
    args: Vec<String>,
    forced: bool,
    prepared: SharedPrepared,
    aborted: bool,
}

impl AdapterCallbacks {
    /// Callbacks for one generation lane without a role callback table.
    #[must_use]
    pub fn new(kind: BackendKind) -> AdapterCallbacks {
        AdapterCallbacks {
            kind,
            host: None,
            args: Vec::new(),
            forced: false,
            prepared: Arc::new(Mutex::new(None)),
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
            host: Some(host),
            args,
            forced,
            prepared: Arc::new(Mutex::new(None)),
            aborted: false,
        }
    }

    /// The lane these callbacks select.
    #[must_use]
    pub fn kind(&self) -> BackendKind {
        self.kind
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
    if state.kind == BackendKind::Product {
        let host = state.host;
        let args = state.args.clone();
        let prepared = Arc::clone(&state.prepared);
        config.make_codegen_backend = Some(Box::new(move |_| {
            Box::new(ProductCodegenBackend::new(host, args, prepared))
        }));
    }
}

fn run_after_analysis(state: &mut AdapterCallbacks, tcx: TyCtxt<'_>) -> Compilation {
    let Some(host) = state.host else {
        return Compilation::Continue;
    };
    if tcx.sess.dcx().has_errors_or_delayed_bugs().is_some() {
        return Compilation::Continue;
    }
    if state.kind == BackendKind::Reference {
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
    if host.has_report_fd() && register_unit_outputs_only(tcx, host).is_err() {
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
    if register_unit_outputs_only(tcx, host).is_err() {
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
    if let Ok(unit) = compile_product_unit(tcx, host, &state.args) {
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
