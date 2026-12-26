//! The `ProductCode` [`CodegenBackend`] implementation.

mod compile;
mod io;

use std::any::Any;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rustc_codegen_ssa::back::archive::ArArchiveBuilderBuilder;
use rustc_codegen_ssa::back::link::link_binary;
use rustc_codegen_ssa::traits::CodegenBackend;
use rustc_codegen_ssa::{CompiledModule, CompiledModules, CrateInfo, ModuleKind, TargetConfig};
use rustc_data_structures::unord::UnordSet;
use rustc_hir::def_id::LOCAL_CRATE;
use rustc_metadata::EncodedMetadata;
use rustc_middle::dep_graph::WorkProductMap;
use rustc_middle::ty::TyCtxt;
use rustc_session::config::{OutputFilenames, OutputType};
use rustc_session::{CodegenBackendInit, EarlySession, IncrCompSession, Session};
use rustc_span::{Symbol, sym};
use rustc_target::spec::{Arch, CfgAbi, Env, Os};

use crate::entry::HostCallbacks;

pub use self::compile::{ProductAbort, compile_product_unit};
pub use self::io::{register_unit_outputs_only, remove_aborted_outputs};

/// Generated relocatable object byte blobs prepared for linking.
pub struct PreparedUnit {
    pub(super) regular_objects: Vec<Vec<u8>>,
    pub(super) allocator_object: Option<Vec<u8>>,
}

/// Shared slot holding the pre-generated unit produced during `after_analysis`.
pub type SharedPrepared = Arc<Mutex<Option<PreparedUnit>>>;

struct ProductOngoing {
    compiled: CompiledModules,
}

/// The product code generation backend installed when `BackendKind::Product` runs.
pub struct ProductCodegenBackend {
    host: Option<HostCallbacks>,
    args: Vec<String>,
    prepared: SharedPrepared,
}

impl ProductCodegenBackend {
    /// Creates a product backend sharing `prepared` with [`crate::backend::AdapterCallbacks`].
    #[must_use]
    pub fn new(
        host: Option<HostCallbacks>,
        args: Vec<String>,
        prepared: SharedPrepared,
    ) -> ProductCodegenBackend {
        ProductCodegenBackend {
            host,
            args,
            prepared,
        }
    }
}

impl CodegenBackend for ProductCodegenBackend {
    fn name(&self) -> &'static str {
        "crabinary_product"
    }

    fn init(&mut self, _sess: &EarlySession) -> CodegenBackendInit {
        CodegenBackendInit {
            global_backend_features: Vec::new(),
            replaced_intrinsics: Vec::new(),
            fallback_intrinsics: vec![sym::type_id_eq],
            thin_lto_supported: false,
        }
    }

    fn target_config(&self, sess: &EarlySession) -> TargetConfig {
        build_target_config(sess)
    }

    fn target_cpu(&self, sess: &Session) -> String {
        sess.opts
            .cg
            .target_cpu
            .clone()
            .unwrap_or_else(|| sess.target.cpu.to_string())
    }

    fn codegen_crate(&self, tcx: TyCtxt<'_>) -> Box<dyn Any> {
        let compiled = run_product_codegen(tcx, self.host, &self.args, &self.prepared);
        Box::new(ProductOngoing { compiled })
    }

    fn join_codegen(
        &self,
        ongoing_codegen: Box<dyn Any>,
        _sess: &Session,
        _incr_comp_session: Option<&IncrCompSession>,
        _outputs: &OutputFilenames,
        _crate_info: &CrateInfo,
    ) -> (CompiledModules, WorkProductMap) {
        unwrap_ongoing(ongoing_codegen)
    }

    fn link(
        &self,
        sess: &Session,
        compiled_modules: CompiledModules,
        crate_info: CrateInfo,
        metadata: EncodedMetadata,
        outputs: &OutputFilenames,
    ) {
        link_binary(
            sess,
            &ArArchiveBuilderBuilder,
            compiled_modules,
            crate_info,
            metadata,
            outputs,
            self.name(),
        );
    }
}

fn build_target_config(sess: &EarlySession) -> TargetConfig {
    let features = default_target_features(&sess.target.arch, &sess.target.os);
    let has_f16_f128 = !(sess.target.arch == Arch::X86_64
        && sess.target.os == Os::Windows
        && sess.target.env == Env::Gnu
        && sess.target.cfg_abi != CfgAbi::Llvm);
    let has_f128_math = has_f16_f128 && sess.target.env == Env::Gnu;
    TargetConfig {
        internal_target_features: UnordSet::from_iter(features),
        has_reliable_f16: has_f16_f128,
        has_reliable_f16_math: has_f16_f128,
        has_reliable_f16b: false,
        has_reliable_f128: has_f16_f128,
        has_reliable_f128_math: has_f128_math,
    }
}

fn default_target_features(arch: &Arch, os: &Os) -> Vec<Symbol> {
    if matches!(*arch, Arch::X86_64 | Arch::X86) && *os != Os::None {
        return vec![sym::fxsr, sym::sse, sym::sse2, Symbol::intern("x87")];
    }
    if *arch != Arch::AArch64 || *os == Os::None {
        return Vec::new();
    }
    if *os == Os::MacOs {
        return vec![sym::neon, sym::aes, sym::sha2, sym::sha3];
    }
    vec![sym::neon]
}

fn run_product_codegen(
    tcx: TyCtxt<'_>,
    host: Option<HostCallbacks>,
    args: &[String],
    prepared: &SharedPrepared,
) -> CompiledModules {
    if !tcx.sess.opts.output_types.should_codegen() {
        return empty_compiled_modules();
    }
    let taken = prepared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let unit = taken.or_else(|| host.and_then(|cb| compile_product_unit(tcx, cb, args).ok()));
    match unit {
        Some(ready) => write_compiled_modules(tcx, &ready),
        None => empty_compiled_modules(),
    }
}

fn unwrap_ongoing(ongoing: Box<dyn Any>) -> (CompiledModules, WorkProductMap) {
    match ongoing.downcast::<ProductOngoing>() {
        Ok(state) => (state.compiled, WorkProductMap::default()),
        Err(_) => (empty_compiled_modules(), WorkProductMap::default()),
    }
}

fn empty_compiled_modules() -> CompiledModules {
    CompiledModules {
        modules: Vec::new(),
        allocator_module: None,
    }
}

fn write_compiled_modules(tcx: TyCtxt<'_>, unit: &PreparedUnit) -> CompiledModules {
    let outputs = tcx.output_filenames(());
    let crate_name = tcx.crate_name(LOCAL_CRATE);
    let mut modules = Vec::with_capacity(unit.regular_objects.len());
    for (idx, bytes) in unit.regular_objects.iter().enumerate() {
        let name = format!("{crate_name}.cgu{idx}");
        let path = outputs.temp_path_for_cgu(OutputType::Object, &name);
        write_object_or_fatal(tcx.sess, &path, bytes);
        modules.push(make_compiled_module(name, ModuleKind::Regular, path));
    }
    let allocator_module = unit.allocator_object.as_ref().map(|bytes| {
        let name = format!("{crate_name}.allocator");
        let path = outputs.temp_path_for_cgu(OutputType::Object, &name);
        write_object_or_fatal(tcx.sess, &path, bytes);
        make_compiled_module(name, ModuleKind::Allocator, path)
    });
    CompiledModules {
        modules,
        allocator_module,
    }
}

fn make_compiled_module(name: String, kind: ModuleKind, object: PathBuf) -> CompiledModule {
    CompiledModule {
        name,
        kind,
        object: Some(object),
        global_asm_object: None,
        dwarf_object: None,
        bytecode: None,
        assembly: None,
        llvm_ir: None,
    }
}

fn write_object_or_fatal(sess: &Session, path: &Path, bytes: &[u8]) {
    if let Some(parent) = path.parent()
        && !parent.as_os_str().is_empty()
        && let Err(err) = fs::create_dir_all(parent)
    {
        sess.dcx()
            .fatal(format!("failed to create {}: {err}", parent.display()));
    }
    if let Err(err) = fs::write(path, bytes) {
        sess.dcx()
            .fatal(format!("failed to write {}: {err}", path.display()));
    }
}
