//! Backend selection for the adapter (S1 task 8, D8, D22, D24).
//!
//! `ReferenceCode` leaves the pinned backend selected by the compiler. The
//! product lane projects the monomorphic items to B5 and asks the role to
//! verify and generate each instance through the callback table. The
//! resulting objects are linked by the pinned shared link code.

extern crate rustc_codegen_ssa;
extern crate rustc_driver;
extern crate rustc_interface;
extern crate rustc_middle;
extern crate rustc_session;
extern crate rustc_span;

use std::any::Any;
use std::path::Path;
use std::process::Command;

use instance::key::{OptLevel, Options};
use instance::verify::verify;
use receipt::digest::Digest;
use receipt::keys::Pin;
use rustc_codegen_ssa::target_features::internal_target_features;
use rustc_codegen_ssa::traits::CodegenBackend;
use rustc_codegen_ssa::{CompiledModule, CompiledModules, CrateInfo, ModuleKind, TargetConfig};
use rustc_interface::interface::Config;
use rustc_middle::dep_graph::WorkProductMap;
use rustc_middle::ty::TyCtxt;
use rustc_session::config::{OutputFilenames, OutputType};
use rustc_session::{EarlySession, IncrCompSession, Session};
use rustc_span::fatal_error::FatalError;

use crate::entry::{CallbackFns, invoke_callback};
use crate::project::project_crate;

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

fn session_options(args: Vec<String>) -> crate::detect::SessionOptions {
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

fn pin_from_sysroot(sysroot: &Path) -> Pin {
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

fn source_files(tcx: TyCtxt<'_>) -> Vec<String> {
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

fn raise_miss(fns: CallbackFns, capability: &str, sources: &[String]) -> ! {
    let mut request = Vec::new();
    request.extend_from_slice(
        &u32::try_from(capability.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    request.extend_from_slice(capability.as_bytes());
    request.extend_from_slice(
        &u32::try_from(sources.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    for source in sources {
        request.extend_from_slice(
            &u32::try_from(source.len())
                .unwrap_or(u32::MAX)
                .to_le_bytes(),
        );
        request.extend_from_slice(source.as_bytes());
    }
    let _ = invoke_callback(fns.report_miss, &request);
    FatalError.raise()
}

fn encode_generate_request(
    required: &[receipt::capability::Capability],
    options: Options,
    raw: &[u8],
) -> Vec<u8> {
    let mut request = vec![
        match options.opt_level {
            OptLevel::None => 0,
            OptLevel::Speed => 1,
        },
        u8::from(options.debug_lines),
        u8::from(options.enable_verifier),
        u8::from(options.regalloc_checker),
    ];
    request.extend_from_slice(
        &u32::try_from(required.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    for capability in required {
        let text = String::from(capability.clone());
        let bytes = text.as_bytes();
        request.extend_from_slice(&u32::try_from(bytes.len()).unwrap_or(u32::MAX).to_le_bytes());
        request.extend_from_slice(bytes);
    }
    request.extend_from_slice(raw);
    request
}

struct ProductContext<'tcx> {
    fns: CallbackFns,
    pin: Pin,
    options: crate::detect::SessionOptions,
    generated: Options,
    tcx: TyCtxt<'tcx>,
}

fn product_module(
    context: &ProductContext<'_>,
    raw: instance::record::RawInstance,
    index: usize,
) -> CompiledModule {
    let sources = raw.body.files.clone();
    let bytes = raw.encode();
    if invoke_callback(context.fns.verify, &bytes).is_err() {
        raise_miss(context.fns, "generate.unknown", &sources);
    }
    let Ok((body, abis)) = verify(raw, &context.pin) else {
        raise_miss(context.fns, "generate.unknown", &sources);
    };
    let required = crate::detect::required_capabilities(&context.options, &[body], &[abis]);
    let request = encode_generate_request(&required, context.generated, &bytes);
    let Ok(object) = invoke_callback(context.fns.generate, &request) else {
        raise_miss(context.fns, "generate.unknown", &sources);
    };
    let name = format!("crabinary{index}");
    let path = context
        .tcx
        .output_filenames(())
        .temp_path_for_cgu(OutputType::Object, &name);
    if let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        raise_miss(context.fns, "generate.unknown", &sources);
    }
    if std::fs::write(&path, object).is_err() {
        raise_miss(context.fns, "generate.unknown", &sources);
    }
    CompiledModule {
        name,
        kind: ModuleKind::Regular,
        object: Some(path),
        global_asm_object: None,
        dwarf_object: None,
        bytecode: None,
        assembly: None,
        llvm_ir: None,
    }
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
        let Ok(instances) = project_crate(tcx, self.pin) else {
            let sources = source_files(tcx);
            raise_miss(self.fns, "generate.unknown", &sources);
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
        apply_config(self.kind, config, self.fns, self.args.clone());
    }
}
