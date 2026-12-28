//! One function owns its compiler storage until the code record owns its bytes.

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::UserFuncName;
use cranelift_codegen::isa::TargetIsa;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use instance::abi::AbiRecords;
use instance::body::{Body, BodyKind, Code};
use instance::key::Options;

use super::debug::DebugLocs;
use super::target_format::CompilationTarget;
use super::{Lowered, Lowerer, target_format, target_isa, unit, unsupported, unwind_call};
use crate::record::CodeRecord;

/// Lowers an unboxed instance body to its code record.
pub(crate) fn generate_body(
    body: &Body,
    abis: AbiRecords,
    options: Options,
) -> Lowered<CodeRecord> {
    generate_in(body, abis, options, &mut Scratch::default())
}

#[derive(Default)]
struct Scratch {
    frontend: Option<FunctionBuilderContext>,
    context: Option<Context>,
}

fn generate_in(
    body: &Body,
    abis: AbiRecords,
    options: Options,
    scratch: &mut Scratch,
) -> Lowered<CodeRecord> {
    let target = target_format::compilation_target(body)?;
    match &body.kind {
        BodyKind::Static(data) => unit::static_record(body, *data, target.format),
        BodyKind::Function(code) | BodyKind::Shim(code) => {
            let isa = target_isa::build(body, &target.triple, options)?;
            compile(body, code, abis, &*isa, &target, options.debug_lines, scratch)
        }
    }
}

fn compile(
    body: &Body,
    code: &Code,
    abis: AbiRecords,
    isa: &dyn TargetIsa,
    target: &CompilationTarget,
    debug_lines: bool,
    scratch: &mut Scratch,
) -> Lowered<CodeRecord> {
    let record = abis.get(code.abi).ok_or_else(unsupported)?;
    let emit_unwind =
        unwind_call::check_function_unwind(record, code, &abis, target.supports_unwind())?;
    let default_call_conv = isa.default_call_conv();
    let signature = crate::abi::lower(record, &body.layouts, default_call_conv, &target.triple)?;
    let context = scratch.context.get_or_insert_with(Context::new);
    let frontend = scratch
        .frontend
        .get_or_insert_with(FunctionBuilderContext::new);
    context.func.name = UserFuncName::user(1, 0);
    context.func.signature.clone_from(&signature.signature);
    let mut lowerer = Lowerer {
        builder: FunctionBuilder::new(&mut context.func, frontend),
        body,
        abis,
        code,
        locals: Vec::new(),
        blocks: Vec::new(),
        ret: signature.ret,
        default_call_conv,
        target_triple: target.triple.clone(),
        windows_x86_64_compiler_rt: target.is_windows_x86_64(),
        supports_unwind: target.supports_unwind(),
        exc_ptr_slot: None,
        debug_locs: debug_lines.then(DebugLocs::new),
    };
    lowerer.init_entry_source_loc()?;
    lowerer.declare_locals(&signature)?;
    lowerer.entry(&signature)?;
    lowerer.blocks()?;
    lowerer.builder.seal_all_blocks();
    lowerer.builder.finalize(isa.frontend_config());
    context
        .compile(isa, &mut ControlPlane::default())
        .map_err(|_| unsupported())?;
    let compiled = context.compiled_code().ok_or_else(unsupported)?;
    unit::function_record(
        body,
        &context.func,
        compiled,
        target.format,
        lowerer.debug_locs.as_ref(),
        emit_unwind.then_some(isa),
    )
}

#[cfg(test)]
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Reuse {
    Fresh,
    Frontend,
    Both,
}

#[cfg(test)]
pub(crate) struct Attempt {
    reuse: Reuse,
    scratch: Scratch,
}

#[cfg(test)]
impl Attempt {
    pub(crate) fn new(reuse: Reuse) -> Self {
        Self {
            reuse,
            scratch: Scratch::default(),
        }
    }

    /// Only finalization clears the frontend. A refused body can bypass it.
    pub(crate) fn run(
        &mut self,
        body: &Body,
        abis: AbiRecords,
        options: Options,
    ) -> Lowered<CodeRecord> {
        let result = generate_in(body, abis, options, &mut self.scratch);
        if result.is_err() || self.reuse == Reuse::Fresh {
            self.scratch = Scratch::default();
        } else if self.reuse == Reuse::Frontend {
            self.scratch.context = None;
        } else if let Some(context) = &mut self.scratch.context {
            context.clear();
        }
        result
    }

    pub(crate) fn retained(&self) -> (bool, bool) {
        (
            self.scratch.frontend.is_some(),
            self.scratch.context.is_some(),
        )
    }
}
