//! The Cranelift target of one instance.

use std::sync::Arc;

use cranelift_codegen::isa::{self, TargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use instance::body::Body;
use instance::key::Options;

use super::{Lowered, unsupported};

const TRIPLE: &str = "x86_64-unknown-linux-gnu";

/// Settings that match the pinned ABI: LLVM-style `i128` passing, ELF general
/// dynamic TLS and inline stack probes.
pub(super) fn target_isa(body: &Body, options: Options) -> Lowered<Arc<dyn TargetIsa>> {
    if body.target.triple != TRIPLE {
        return Err(unsupported());
    }
    let mut flags = settings::builder();
    let values = [
        ("opt_level", options.opt_level.name().to_string()),
        ("enable_verifier", options.enable_verifier.to_string()),
        ("regalloc_checker", options.regalloc_checker.to_string()),
        ("is_pic", body.target.pic.to_string()),
        ("enable_llvm_abi_extensions", "true".to_string()),
        ("tls_model", "elf_gd".to_string()),
        ("enable_probestack", "true".to_string()),
        ("probestack_strategy", "inline".to_string()),
    ];
    for (name, value) in values {
        flags.set(name, &value).map_err(|_| unsupported())?;
    }
    isa::lookup_by_name(TRIPLE)
        .map_err(|_| unsupported())?
        .finish(settings::Flags::new(flags))
        .map_err(|_| unsupported())
}
