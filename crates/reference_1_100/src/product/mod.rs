//! The `ProductCode` [`CodegenBackend`] implementation.

mod compile;
mod io;
mod sources;

use std::any::Any;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

use rustc_codegen_ssa::back::archive::ArArchiveBuilderBuilder;
use rustc_codegen_ssa::back::link::link_binary;
use rustc_codegen_ssa::traits::CodegenBackend;
use rustc_codegen_ssa::{CompiledModule, CompiledModules, CrateInfo, ModuleKind, TargetConfig};
use rustc_hir::def_id::LOCAL_CRATE;
use rustc_metadata::EncodedMetadata;
use rustc_middle::dep_graph::WorkProductMap;
use rustc_middle::ty::TyCtxt;
use rustc_session::config::{OutputFilenames, OutputType};
use rustc_session::{CodegenBackendInit, EarlySession, IncrCompSession, Session};
use rustc_span::sym;

use crate::entry::HostCallbacks;

pub use self::compile::{ProductAbort, compile_product_unit, verify_reference_unit_grants};
pub use self::io::{register_unit_outputs_only, remove_aborted_outputs};
pub use self::sources::{RecordingFileLoader, SharedObservedSources, new_observed_sources};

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
    reference: Box<dyn CodegenBackend>,
    host: Option<HostCallbacks>,
    args: Vec<String>,
    prepared: SharedPrepared,
    observed: SharedObservedSources,
}

impl ProductCodegenBackend {
    /// Creates a product backend delegating target configuration to `reference`.
    #[must_use]
    pub fn new(
        reference: Box<dyn CodegenBackend>,
        host: Option<HostCallbacks>,
        args: Vec<String>,
        prepared: SharedPrepared,
        observed: SharedObservedSources,
    ) -> ProductCodegenBackend {
        ProductCodegenBackend {
            reference,
            host,
            args,
            prepared,
            observed,
        }
    }
}

impl CodegenBackend for ProductCodegenBackend {
    fn name(&self) -> &'static str {
        "crabinary_product"
    }

    fn init(&mut self, sess: &EarlySession) -> CodegenBackendInit {
        let ref_init = self.reference.init(sess);
        CodegenBackendInit {
            global_backend_features: ref_init.global_backend_features,
            replaced_intrinsics: Vec::new(),
            fallback_intrinsics: vec![sym::type_id_eq],
            thin_lto_supported: false,
        }
    }

    fn target_config(&self, sess: &EarlySession) -> TargetConfig {
        self.reference.target_config(sess)
    }

    fn target_cpu(&self, sess: &Session) -> String {
        self.reference.target_cpu(sess)
    }

    fn codegen_crate(&self, tcx: TyCtxt<'_>) -> Box<dyn Any> {
        let compiled =
            run_product_codegen(tcx, self.host, &self.args, &self.prepared, &self.observed);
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

fn run_product_codegen(
    tcx: TyCtxt<'_>,
    host: Option<HostCallbacks>,
    args: &[String],
    prepared: &SharedPrepared,
    observed: &SharedObservedSources,
) -> CompiledModules {
    if !tcx.sess.opts.output_types.should_codegen() {
        return empty_compiled_modules();
    }
    let taken = prepared
        .lock()
        .unwrap_or_else(std::sync::PoisonError::into_inner)
        .take();
    let unit =
        taken.or_else(|| host.and_then(|cb| compile_product_unit(tcx, cb, args, observed).ok()));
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
