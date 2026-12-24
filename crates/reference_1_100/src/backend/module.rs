//! Code generation of one instance through the role callbacks.

use super::rustc_codegen_ssa::{CompiledModule, ModuleKind};
use super::rustc_session::config::OutputType;
use instance::key::{OptLevel, Options};
use instance::record::RawInstance;
use instance::verify::verify;
use receipt::keys::Pin;
use rustc_middle::ty::TyCtxt;
use rustc_span::fatal_error::FatalError;

use crate::entry::{CallbackFns, invoke_callback};

pub(super) fn miss_request(capability: &str, sources: &[String]) -> Vec<u8> {
    let mut request = Vec::new();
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

pub(super) fn raise_miss(fns: CallbackFns, capability: &str, sources: &[String]) -> ! {
    let request = miss_request(capability, sources);
    let _ = invoke_callback(fns.report_miss, &request);
    FatalError.raise()
}

fn push_text(request: &mut Vec<u8>, text: &str) {
    request.extend_from_slice(&u32::try_from(text.len()).unwrap_or(u32::MAX).to_le_bytes());
    request.extend_from_slice(text.as_bytes());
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
        push_text(&mut request, &String::from(capability.clone()));
    }
    request.extend_from_slice(raw);
    request
}

pub(super) struct ProductContext<'tcx> {
    pub fns: CallbackFns,
    pub pin: Pin,
    pub options: crate::detect::SessionOptions,
    pub generated: Options,
    pub tcx: TyCtxt<'tcx>,
}

pub(super) fn product_module(
    context: &ProductContext<'_>,
    raw: RawInstance,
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
