use std::sync::Arc;

use cranelift_codegen::isa::{self, TargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use instance::body::Body;
use instance::key::Options;
use target_lexicon::{Architecture, Triple};

use super::{Lowered, unsupported};

pub(super) fn build(body: &Body, triple: &Triple, options: Options) -> Lowered<Arc<dyn TargetIsa>> {
    let mut flags = settings::builder();
    let values = [
        ("opt_level", options.opt_level.name().to_string()),
        ("enable_verifier", options.enable_verifier.to_string()),
        ("regalloc_checker", options.regalloc_checker.to_string()),
        ("is_pic", body.target.pic.to_string()),
    ];
    for (name, value) in values {
        flags.set(name, &value).map_err(|_| unsupported())?;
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
