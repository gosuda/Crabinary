//! Backend selection for the adapter (S1 task 8, D8, D22, D24).
//!
//! `ReferenceCode` leaves the pinned backend selected by the compiler. The
//! product lane projects the monomorphic items to B5 and asks the role to
//! verify and generate each instance through the callback table. The
//! allocator shim and the `main` wrapper that the reference backend would
//! emit are synthesized as B5 instances too. The resulting objects are linked
//! by the pinned shared link code.

extern crate rustc_abi;
extern crate rustc_ast;
extern crate rustc_codegen_ssa;
extern crate rustc_driver;
extern crate rustc_hir;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;
extern crate rustc_structures;
extern crate rustc_symbol_mangling;
extern crate rustc_target;

mod detect;
mod module;
mod shim;
mod start;
mod synth;

use std::any::Any;

use instance::body::{Linkage, Visibility};
use instance::key::{OptLevel, Options};
use receipt::capability::lto::codegen_value;
use receipt::keys::Pin;
use rustc_codegen_ssa::target_features::internal_target_features;
use rustc_codegen_ssa::traits::CodegenBackend;
use rustc_codegen_ssa::{CompiledModules, CrateInfo, TargetConfig};
use rustc_interface::interface::Config;
use rustc_middle::dep_graph::WorkProductMap;
use rustc_middle::ty::TyCtxt;
use rustc_session::config::OutputFilenames;
use rustc_session::{EarlySession, IncrCompSession, Session};
use rustc_span::fatal_error::FatalError;

use crate::entry::CallbackFns;
use crate::project::{ProjectError, ProjectedUnit, project_crate};

use self::module::product_modules;
use self::synth::Template;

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

pub(super) fn session_options(args: Vec<String>) -> crate::detect::SessionOptions {
    let mut options = crate::detect::SessionOptions::from_args(args);
    options.panic_unwind = codegen_value(&options.args, "panic") != Some("abort");
    options.debug_vars = false;
    options
}

fn generation_options(args: &[String]) -> Options {
    let opt_level = if crate::detect::opt_level_of(args) == "0" {
        OptLevel::None
    } else {
        OptLevel::Speed
    };
    let debug_lines =
        codegen_value(args, "debuginfo").is_some_and(|value| !matches!(value, "0" | "none"));
    Options {
        debug_lines,
        enable_verifier: true,
        opt_level,
        regalloc_checker: true,
    }
}

fn product_target_config(sess: &EarlySession) -> TargetConfig {
    let abi_required_features = sess.target.abi_required_features();
    let internal = internal_target_features::<0>(
        sess,
        |_feature| std::iter::empty::<&str>().collect(),
        |feature| abi_required_features.required.contains(&feature),
    );
    TargetConfig {
        internal_target_features: internal,
        has_reliable_f16: true,
        has_reliable_f16_math: true,
        has_reliable_f16b: true,
        has_reliable_f128: true,
        has_reliable_f128_math: true,
    }
}

fn source_path(name: &rustc_span::FileName) -> String {
    name.prefer_remapped_unconditionally()
        .to_string_lossy()
        .into_owned()
}

pub(super) fn source_files(tcx: TyCtxt<'_>) -> Vec<String> {
    tcx.sess
        .source_map()
        .files()
        .iter()
        .map(|file| source_path(&file.name))
        .collect()
}

/// Every instance of the crate: the projected items plus the functions the
/// reference backend synthesizes. Each instance is its own object, so a
/// symbol local to a codegen unit must be visible to the other objects.
pub(super) fn crate_instances(tcx: TyCtxt<'_>, pin: Pin) -> ProjectedUnit {
    let mut unit = project_crate(tcx, pin);
    if let Err(error) = synthesize(tcx, pin, &mut unit) {
        unit.refuse(error.capability());
    }
    unit
}

fn synthesize(tcx: TyCtxt<'_>, pin: Pin, unit: &mut ProjectedUnit) -> Result<(), ProjectError> {
    for raw in &mut unit.instances {
        if raw.body.linkage == Linkage::Internal {
            raw.body.linkage = Linkage::External;
            raw.body.visibility = Visibility::Hidden;
        }
    }
    let Some(first) = unit.instances.first() else {
        return Ok(());
    };
    let template = Template {
        pin,
        target: first.body.target.clone(),
        file: tcx
            .sess
            .source_map()
            .files()
            .first()
            .map(|file| source_path(&file.name))
            .ok_or(ProjectError::Unsupported("synthesized instance"))?,
    };
    unit.instances.extend(
        shim::instances(tcx, &template).ok_or(ProjectError::Unsupported("synthesized instance"))?,
    );
    unit.instances.extend(
        start::instances(tcx, &template)
            .ok_or(ProjectError::Unsupported("synthesized instance"))?,
    );
    Ok(())
}

struct ProductBackend {
    fns: CallbackFns,
    options: crate::detect::SessionOptions,
    generated: Options,
    cpu: String,
}

impl ProductBackend {
    fn new(sess: &EarlySession, fns: CallbackFns, args: &[String]) -> ProductBackend {
        let options = session_options(args.to_vec());
        let generated = generation_options(args);
        let cpu = sess
            .opts
            .cg
            .target_cpu
            .clone()
            .unwrap_or_else(|| sess.target.cpu.to_string());
        ProductBackend {
            fns,
            options,
            generated,
            cpu,
        }
    }
}

impl CodegenBackend for ProductBackend {
    fn name(&self) -> &'static str {
        "crabinary"
    }

    fn target_config(&self, sess: &EarlySession) -> TargetConfig {
        product_target_config(sess)
    }

    fn target_cpu(&self, _sess: &Session) -> String {
        self.cpu.clone()
    }

    fn codegen_crate(&self, tcx: TyCtxt<'_>) -> Box<dyn Any> {
        let unit = detect::product(tcx, &self.options, self.fns);
        let modules = product_modules(tcx, self.fns, self.generated, unit);
        Box::new(CompiledModules {
            modules,
            allocator_module: None,
        })
    }

    fn join_codegen(
        &self,
        ongoing_codegen: Box<dyn Any>,
        _sess: &Session,
        _incr_comp_session: Option<&IncrCompSession>,
        _outputs: &OutputFilenames,
        _crate_info: &CrateInfo,
    ) -> (CompiledModules, WorkProductMap) {
        let Ok(modules) = ongoing_codegen.downcast::<CompiledModules>() else {
            FatalError.raise();
        };
        (*modules, WorkProductMap::default())
    }
}

/// The backend the closure creates for one lane.
#[must_use]
pub fn make_codegen_backend(
    kind: BackendKind,
    sess: &EarlySession,
    fns: CallbackFns,
    args: &[String],
) -> Box<dyn CodegenBackend> {
    match kind {
        BackendKind::Reference => reference_backend(sess),
        BackendKind::Product => Box::new(ProductBackend::new(sess, fns, args)),
    }
}

/// Applies the lane to a compiler config: the reference lane leaves
/// `make_codegen_backend` unset so the pinned interface selects its own
/// backend; the product lane installs the product backend factory.
pub fn apply_config(kind: BackendKind, config: &mut Config, fns: CallbackFns, args: Vec<String>) {
    if kind == BackendKind::Product {
        config.make_codegen_backend = Some(Box::new(move |sess| {
            make_codegen_backend(kind, sess, fns, &args)
        }));
    }
}

/// The adapter callbacks; `config` is the one backend hook.
pub struct AdapterCallbacks {
    kind: BackendKind,
    fns: CallbackFns,
    args: Vec<String>,
}

impl AdapterCallbacks {
    /// Callbacks for one generation lane, fixed before analysis.
    #[must_use]
    pub fn new(kind: BackendKind, fns: CallbackFns, args: Vec<String>) -> AdapterCallbacks {
        AdapterCallbacks { kind, fns, args }
    }

    /// The lane these callbacks select.
    #[must_use]
    pub fn kind(&self) -> BackendKind {
        self.kind
    }
}

impl rustc_driver::Callbacks for AdapterCallbacks {
    fn config(&mut self, config: &mut Config) {
        rustc_driver::Callbacks::config(&mut rustc_driver::TimePassesCallbacks::default(), config);
        apply_config(self.kind, config, self.fns, self.args.clone());
    }

    fn after_analysis(
        &mut self,
        _compiler: &rustc_interface::interface::Compiler,
        tcx: TyCtxt<'_>,
    ) -> rustc_driver::Compilation {
        if self.kind == BackendKind::Reference
            && detect::forced_reference()
            && detect::reference(tcx, &self.args, self.fns)
        {
            return rustc_driver::Compilation::Stop;
        }
        rustc_driver::Compilation::Continue
    }
}
