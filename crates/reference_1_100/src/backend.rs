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
use std::path::Path;
use std::process::Command;

use instance::body::{Linkage, Visibility};
use instance::key::{OptLevel, Options};
use instance::record::RawInstance;
use receipt::digest::Digest;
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
use crate::project::{ProjectError, project_crate};

use self::module::{ProductContext, product_module, raise_miss};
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

fn codegen_value(args: &[String], key: &str) -> Option<String> {
    let joined = format!("{key}=");
    let mut rest = args.iter();
    while let Some(arg) = rest.next() {
        if let Some(value) = arg.strip_prefix("-C").and_then(|v| v.strip_prefix(&joined)) {
            return Some(value.to_owned());
        }
        if let Some(value) = arg
            .strip_prefix("--codegen")
            .and_then(|v| v.strip_prefix(&joined))
        {
            return Some(value.to_owned());
        }
        if matches!(arg.as_str(), "-C" | "--codegen")
            && let Some(value) = rest.next().and_then(|v| v.strip_prefix(&joined))
        {
            return Some(value.to_owned());
        }
    }
    None
}

pub(super) fn session_options(args: Vec<String>) -> crate::detect::SessionOptions {
    let mut options = crate::detect::SessionOptions::from_args(args);
    options.panic_unwind = codegen_value(&options.args, "panic").as_deref() != Some("abort");
    options.debug_vars = false;
    options
}

fn generation_options(args: &[String]) -> Options {
    let opt_level = if crate::detect::opt_level_of(args) == "0" {
        OptLevel::None
    } else {
        OptLevel::Speed
    };
    let debug_lines = codegen_value(args, "debuginfo")
        .is_some_and(|value| !matches!(value.as_str(), "0" | "none"));
    Options {
        debug_lines,
        enable_verifier: true,
        opt_level,
        regalloc_checker: true,
    }
}

pub(super) fn pin_from_sysroot(sysroot: &Path) -> Pin {
    let output = Command::new(sysroot.join("bin/rustc"))
        .arg("-vV")
        .output()
        .ok()
        .filter(|output| output.status.success())
        .map_or_default(|output| output.stdout);
    Pin::new(Digest::of(&output))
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

pub(super) fn source_files(tcx: TyCtxt<'_>) -> Vec<String> {
    tcx.sess
        .source_map()
        .files()
        .iter()
        .map(|file| {
            file.name
                .prefer_remapped_unconditionally()
                .to_string_lossy()
                .into_owned()
        })
        .collect()
}

/// Every instance of the crate: the projected items plus the functions the
/// reference backend synthesizes. Each instance is its own object, so a
/// symbol local to a codegen unit must be visible to the other objects.
pub(super) fn crate_instances(tcx: TyCtxt<'_>, pin: Pin) -> Result<Vec<RawInstance>, ProjectError> {
    let mut instances = project_crate(tcx, pin)?;
    for raw in &mut instances {
        if raw.body.linkage == Linkage::Internal {
            raw.body.linkage = Linkage::External;
            raw.body.visibility = Visibility::Hidden;
        }
    }
    let Some(first) = instances.first() else {
        return Ok(instances);
    };
    let template = Template {
        pin,
        target: first.body.target.clone(),
        file: source_files(tcx)
            .into_iter()
            .next()
            .ok_or(ProjectError::Unsupported("synthesized instance"))?,
    };
    instances.extend(
        shim::instances(tcx, &template).ok_or(ProjectError::Unsupported("synthesized instance"))?,
    );
    instances.extend(
        start::instances(tcx, &template)
            .ok_or(ProjectError::Unsupported("synthesized instance"))?,
    );
    Ok(instances)
}

struct ProductBackend {
    fns: CallbackFns,
    pin: Pin,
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
            pin: pin_from_sysroot(sess.opts.sysroot.path()),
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
        let instances = match crate_instances(tcx, self.pin) {
            Ok(instances) => instances,
            Err(error) => {
                let sources = source_files(tcx);
                raise_miss(self.fns, &String::from(error.capability()), &sources);
            }
        };
        let context = ProductContext {
            fns: self.fns,
            pin: self.pin,
            options: self.options.clone(),
            generated: self.generated,
            tcx,
        };
        let modules = instances
            .into_iter()
            .enumerate()
            .map(|(index, raw)| product_module(&context, raw, index))
            .collect();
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
            && detect::forced_candidate()
            && detect::reference(tcx, &self.args, self.fns)
        {
            return rustc_driver::Compilation::Stop;
        }
        rustc_driver::Compilation::Continue
    }
}
