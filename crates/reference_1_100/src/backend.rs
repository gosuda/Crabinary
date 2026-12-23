//! Backend selection for the adapter (S1 task 8, D8, D22, D24).
//!
//! The generation lane is fixed before analysis. For `ReferenceCode` the
//! pinned interface selects the reference LLVM backend itself when
//! `make_codegen_backend` is `None`. For `ProductCode` the role sets the
//! hook in `Callbacks::config`; until the product backend lands, the hook
//! returns the reference backend from
//! `rustc_interface::util::get_codegen_backend`, so no product code is
//! silently claimed.

extern crate rustc_codegen_ssa;
extern crate rustc_driver;
extern crate rustc_interface;
extern crate rustc_session;

use rustc_codegen_ssa::traits::CodegenBackend;
use rustc_interface::interface::Config;
use rustc_session::EarlySession;

use crate::entry::CallbackTable;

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

/// Whether a product backend is available in this build. It is not yet:
/// the product path returns the reference backend until it lands.
#[must_use]
pub const fn product_backend_available() -> bool {
    false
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

/// The backend the hook creates for one lane. The product lane returns the
/// reference backend while [`product_backend_available`] is false.
#[must_use]
pub fn make_codegen_backend(_kind: BackendKind, sess: &EarlySession) -> Box<dyn CodegenBackend> {
    reference_backend(sess)
}

/// Applies the lane to a compiler config: the reference lane leaves
/// `make_codegen_backend` unset so the pinned interface selects its own
/// backend; the product lane installs the hook above.
pub fn apply_config(kind: BackendKind, config: &mut Config) {
    if kind == BackendKind::Product {
        config.make_codegen_backend = Some(Box::new(move |sess| make_codegen_backend(kind, sess)));
    }
}

/// The adapter callbacks; `config` is the one backend hook.
pub struct AdapterCallbacks {
    kind: BackendKind,
    callbacks: usize,
}

impl AdapterCallbacks {
    /// Callbacks for one generation lane, fixed before analysis.
    ///
    /// `callbacks` is the opaque callback-table pointer supplied by the
    /// entry point; it may be null when no table was supplied.
    #[must_use]
    pub fn new(kind: BackendKind, callbacks: *const CallbackTable) -> AdapterCallbacks {
        AdapterCallbacks {
            kind,
            callbacks: callbacks as usize,
        }
    }

    /// The lane these callbacks select.
    #[must_use]
    pub fn kind(&self) -> BackendKind {
        self.kind
    }

    /// The opaque callback-table address supplied to `new`.
    #[must_use]
    pub fn callbacks_addr(&self) -> usize {
        self.callbacks
    }
}

impl rustc_driver::Callbacks for AdapterCallbacks {
    fn config(&mut self, config: &mut Config) {
        apply_config(self.kind, config);
    }
}
