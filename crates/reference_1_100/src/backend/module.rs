//! Code generation through the role callbacks after unit-wide detection.

use super::detect::VerifiedUnit;
use super::rustc_codegen_ssa::{CompiledModule, ModuleKind};
use super::rustc_session::config::OutputType;
use super::source_files;
use instance::key::{OptLevel, Options};
use instance::record::encode;
use receipt::capability::Capability;
use rustc_middle::ty::TyCtxt;
use rustc_span::fatal_error::FatalError;

use crate::entry::{CallbackFns, invoke_callback};

#[derive(Clone, Copy)]
pub(super) enum Report {
    Required,
    Refused,
}

pub(super) fn miss_request(kind: Report, capability: &str, sources: &[String]) -> Vec<u8> {
    let mut request = vec![match kind {
        Report::Required => b'?',
        Report::Refused => b'!',
    }];
    push_text(&mut request, capability);
    request.extend_from_slice(
        &u32::try_from(sources.len())
            .unwrap_or(u32::MAX)
            .to_le_bytes(),
    );
    for source in sources {
        push_text(&mut request, source);
    }
    request
}

pub(super) fn raise_miss(tcx: TyCtxt<'_>, fns: CallbackFns, capability: &str) -> ! {
    let request = miss_request(Report::Refused, capability, &source_files(tcx));
    let _ = invoke_callback(fns.report_miss, &request);
    FatalError.raise()
}

fn push_text(request: &mut Vec<u8>, text: &str) {
    request.extend_from_slice(&u32::try_from(text.len()).unwrap_or(u32::MAX).to_le_bytes());
    request.extend_from_slice(text.as_bytes());
}

fn generate_header(required: Vec<Capability>, options: Options) -> Vec<u8> {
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
        push_text(&mut request, &String::from(capability));
    }
    request
}

pub(super) fn product_modules(
    tcx: TyCtxt<'_>,
    fns: CallbackFns,
    options: Options,
    unit: VerifiedUnit,
) -> Vec<CompiledModule> {
    if unit.instances.is_empty() {
        if super::detect::stop_for_requirements(tcx, fns, unit.required) {
            FatalError.raise();
        }
        return Vec::new();
    }
    let mut request = generate_header(unit.required, options);
    let header_len = request.len();
    let mut modules = Vec::with_capacity(unit.instances.len());
    for (index, (body, abis)) in unit.instances.into_iter().enumerate() {
        let bytes = encode(&body, &abis, unit.pin);
        if invoke_callback(fns.verify, &bytes).is_err() {
            raise_miss(tcx, fns, "generate.unknown");
        }
        request.truncate(header_len);
        request.extend_from_slice(&bytes);
        let Ok(object) = invoke_callback(fns.generate, &request) else {
            raise_miss(tcx, fns, "generate.unknown");
        };
        modules.push(write_object(tcx, fns, index, &object));
    }
    modules
}

fn write_object(tcx: TyCtxt<'_>, fns: CallbackFns, index: usize, object: &[u8]) -> CompiledModule {
    let name = format!("crabinary{index}");
    let path = tcx
        .output_filenames(())
        .temp_path_for_cgu(OutputType::Object, &name);
    if let Some(parent) = path.parent()
        && std::fs::create_dir_all(parent).is_err()
    {
        raise_miss(tcx, fns, "generate.unknown");
    }
    if std::fs::write(&path, object).is_err() {
        raise_miss(tcx, fns, "generate.unknown");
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
