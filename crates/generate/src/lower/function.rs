//! One function owns its compiler storage until the code record owns its bytes.

mod reuse;

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{Function, UserFuncName};
use cranelift_codegen::isa::TargetIsa;
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext};
use instance::abi::AbiRecords;
use instance::body::{Body, BodyKind, Code};
use instance::key::Options;

use self::reuse::Buffers;
pub use self::reuse::Generator;
use super::debug::DebugLocs;
use super::target_format::CompilationTarget;
use super::{
    DebugUnit, Lowered, Lowerer, target_format, target_isa, unit, unsupported, unwind_call,
};
use crate::abi::CallSignature;
use crate::record::CodeRecord;
use crate::variadic::Thunk;

/// Lowers an unboxed instance body to its code record.
pub(crate) fn generate_body(
    body: &Body,
    abis: AbiRecords,
    options: Options,
) -> Lowered<CodeRecord> {
    generate_in(body, abis, options, |job, abis| fresh(job, abis, None))
}

pub(super) struct FunctionExtras {
    pub(super) debug: Option<DebugLocs>,
    pub(super) thunks: Vec<Thunk>,
}

struct Job<'a> {
    body: &'a Body,
    code: &'a Code,
    isa: &'a dyn TargetIsa,
    target: &'a CompilationTarget,
    signature: CallSignature,
    debug_lines: bool,
    emit_unwind: bool,
}

fn generate_in(
    body: &Body,
    abis: AbiRecords,
    options: Options,
    compile: impl FnOnce(&Job<'_>, AbiRecords) -> Lowered<CodeRecord>,
) -> Lowered<CodeRecord> {
    let target = target_format::compilation_target(body)?;
    let code = match &body.kind {
        BodyKind::Static(data) => return unit::static_record(body, *data, target.format),
        BodyKind::Function(code) | BodyKind::Shim(code) => code,
    };
    let isa = target_isa::build(body, &target.triple, options)?;
    compile_for(body, code, abis, options, &target, &*isa, compile)
}

fn compile_for<T>(
    body: &Body,
    code: &Code,
    abis: AbiRecords,
    options: Options,
    target: &CompilationTarget,
    isa: &dyn TargetIsa,
    compile: impl FnOnce(&Job<'_>, AbiRecords) -> Lowered<T>,
) -> Lowered<T> {
    let record = abis.get(code.abi).ok_or_else(unsupported)?;
    if record.variadic {
        return Err(receipt::capability::capability_for_generate_construct(
            "c-variadic-call",
        ));
    }
    let emit_unwind =
        unwind_call::check_function_unwind(record, code, &abis, target.supports_unwind())?;
    let default_call_conv = isa.default_call_conv();
    let signature = crate::abi::lower(record, &body.layouts, default_call_conv, &target.triple)?;
    let job = Job {
        body,
        code,
        isa,
        target,
        signature,
        debug_lines: options.debug_lines,
        emit_unwind,
    };
    compile(&job, abis)
}

#[cfg(test)]
pub(crate) fn lower_body_ir(body: &Body, abis: AbiRecords, options: Options) -> Lowered<String> {
    let target = target_format::compilation_target(body)?;
    let code = match &body.kind {
        BodyKind::Static(_) => return Err(unsupported()),
        BodyKind::Function(code) | BodyKind::Shim(code) => code,
    };
    let isa = target_isa::build(body, &target.triple, options)?;
    compile_for(body, code, abis, options, &target, &*isa, |job, abis| {
        let mut func = job.new_function();
        job.lower(abis, &mut func, &mut FunctionBuilderContext::new())?;
        Ok(func.to_string())
    })
}

fn fresh(job: &Job<'_>, abis: AbiRecords, group: Option<&mut DebugUnit>) -> Lowered<CodeRecord> {
    let mut func = job.new_function();
    let data = job.lower(abis, &mut func, &mut FunctionBuilderContext::new())?;
    job.emit(&mut Context::for_function(func), &data, group)
}

impl Job<'_> {
    fn new_function(&self) -> Function {
        Function::with_name_signature(UserFuncName::user(1, 0), self.signature.signature.clone())
    }

    fn lower(
        &self,
        abis: AbiRecords,
        func: &mut Function,
        frontend: &mut FunctionBuilderContext,
    ) -> Lowered<FunctionExtras> {
        self.lower_into(abis, func, frontend, &mut Buffers::default())
    }

    fn lower_into(
        &self,
        abis: AbiRecords,
        func: &mut Function,
        frontend: &mut FunctionBuilderContext,
        buffers: &mut Buffers,
    ) -> Lowered<FunctionExtras> {
        let mut lowerer = Lowerer {
            builder: FunctionBuilder::new(func, frontend),
            body: self.body,
            abis,
            code: self.code,
            locals: std::mem::take(&mut buffers.locals),
            blocks: std::mem::take(&mut buffers.blocks),
            ret: self.signature.ret,
            default_call_conv: self.isa.default_call_conv(),
            target_triple: self.target.triple.clone(),
            windows_x86_64_compiler_rt: self.target.is_windows_x86_64(),
            supports_unwind: self.target.supports_unwind(),
            exc_ptr_slot: None,
            debug_locs: self.debug_lines.then(DebugLocs::new),
            thunks: Vec::new(),
        };
        lowerer.init_entry_source_loc()?;
        lowerer.declare_locals(&self.signature, &mut buffers.on_stack)?;
        lowerer.entry(&self.signature)?;
        lowerer.blocks()?;
        lowerer.builder.seal_all_blocks();
        lowerer.builder.finalize(self.isa.frontend_config());
        lowerer.locals.clear();
        lowerer.blocks.clear();
        buffers.locals = lowerer.locals;
        buffers.blocks = lowerer.blocks;
        buffers.on_stack.clear();
        Ok(FunctionExtras {
            debug: lowerer.debug_locs,
            thunks: lowerer.thunks,
        })
    }

    fn emit(
        &self,
        context: &mut Context,
        data: &FunctionExtras,
        group: Option<&mut DebugUnit>,
    ) -> Lowered<CodeRecord> {
        context
            .compile(self.isa, &mut ControlPlane::default())
            .map_err(|_| unsupported())?;
        let compiled = context.compiled_code().ok_or_else(unsupported)?;
        unit::function_record(
            self.body,
            &context.func,
            compiled,
            self.target.format,
            (data, self.emit_unwind.then_some(self.isa), group),
        )
    }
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
    frontend: Option<FunctionBuilderContext>,
    context: Option<Context>,
}

#[cfg(test)]
impl Attempt {
    pub(crate) fn new(reuse: Reuse) -> Self {
        Self {
            reuse,
            frontend: None,
            context: None,
        }
    }

    /// Only finalization clears the frontend. A refused body can bypass it.
    pub(crate) fn run(
        &mut self,
        body: &Body,
        abis: AbiRecords,
        options: Options,
    ) -> Lowered<CodeRecord> {
        let result = generate_in(body, abis, options, |job, abis| self.compile(job, abis));
        if result.is_err() {
            self.frontend = None;
            self.context = None;
        }
        result
    }

    fn compile(&mut self, job: &Job<'_>, abis: AbiRecords) -> Lowered<CodeRecord> {
        if self.reuse == Reuse::Fresh {
            return fresh(job, abis, None);
        }
        let frontend = self
            .frontend
            .get_or_insert_with(FunctionBuilderContext::new);
        if self.reuse == Reuse::Frontend {
            let mut func = job.new_function();
            let data = job.lower(abis, &mut func, frontend)?;
            return job.emit(&mut Context::for_function(func), &data, None);
        }
        let context = self.context.get_or_insert_with(Context::new);
        context.func.name = UserFuncName::user(1, 0);
        context.func.signature.clone_from(&job.signature.signature);
        let data = job.lower(abis, &mut context.func, frontend)?;
        let record = job.emit(context, &data, None)?;
        context.clear();
        Ok(record)
    }

    /// Slots in the layout block map after clearing, excluding all other buffers.
    pub(crate) fn block_capacity(&self) -> usize {
        self.context
            .as_ref()
            .map_or(0, |ctx| ctx.func.layout.block_capacity())
    }

    pub(crate) fn retained(&self) -> (bool, bool) {
        (self.frontend.is_some(), self.context.is_some())
    }
}
