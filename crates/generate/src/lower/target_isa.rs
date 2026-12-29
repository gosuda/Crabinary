use std::sync::Arc;

use cranelift_codegen::isa::{self, TargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use instance::body::Body;
use instance::key::Options;
use target_lexicon::{Architecture, BinaryFormat, Triple};

use super::{Lowered, unsupported};

pub(super) fn build(body: &Body, triple: &Triple, options: Options) -> Lowered<Arc<dyn TargetIsa>> {
    let mut flags = settings::builder();
    let values = [
        ("opt_level", options.opt_level.name().to_string()),
        ("enable_verifier", options.enable_verifier.to_string()),
        ("regalloc_checker", options.regalloc_checker.to_string()),
        ("is_pic", body.target.pic.to_string()),
        (
            "preserve_frame_pointers",
            preserve_frame_pointers(triple).to_string(),
        ),
        ("enable_probestack", uses_stack_probes(triple).to_string()),
        ("probestack_strategy", "inline".to_string()),
        ("enable_llvm_abi_extensions", "true".to_string()),
        ("tls_model", tls_model(triple).to_string()),
    ];
    for (name, value) in values {
        flags.set(name, &value).map_err(|_| unsupported())?;
    }
    if body.target.triple == "x86_64-unknown-linux-gnu" {
        flags
            .set("tls_model", "elf_gd")
            .map_err(|_| unsupported())?;
    }
    let mut builder = isa::lookup(triple.clone()).map_err(|_| unsupported())?;
    if triple.architecture == Architecture::X86_64 {
        builder
            .enable(&body.target.cpu)
            .map_err(|_| unsupported())?;
    }
    builder
        .finish(settings::Flags::new(flags))
        .map_err(|_| unsupported())
}

fn preserve_frame_pointers(triple: &Triple) -> bool {
    matches!(
        triple.to_string().as_str(),
        "aarch64-unknown-linux-gnu"
            | "aarch64-linux-android"
            | "aarch64-pc-windows-msvc"
            | "aarch64-apple-darwin"
            | "aarch64-apple-ios"
            | "aarch64-apple-ios-sim"
            | "x86_64-apple-darwin"
            | "x86_64-apple-ios"
    )
}

fn uses_stack_probes(triple: &Triple) -> bool {
    matches!(
        triple.architecture,
        Architecture::Aarch64(_) | Architecture::X86_64
    )
}

fn tls_model(triple: &Triple) -> &'static str {
    if matches!(
        triple.architecture,
        Architecture::X86_64 | Architecture::Aarch64(_)
    ) && triple.binary_format == BinaryFormat::Elf
    {
        return "elf_gd";
    }
    if matches!(
        triple.architecture,
        Architecture::X86_64 | Architecture::Aarch64(_)
    ) && triple.binary_format == BinaryFormat::Macho
    {
        return "macho";
    }
    if triple.architecture == Architecture::X86_64 && triple.binary_format == BinaryFormat::Coff {
        return "coff";
    }
    "none"
}
