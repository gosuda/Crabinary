//! Lowering of one B5 instance to Cranelift IR (S1 task 14).
//!
//! A local is an SSA variable only when every access reads or writes it whole,
//! or reads the pointer it holds; every other local is a stack slot. A
//! construct without a lowering returns the capability that owns it, or
//! `generate.unknown` (D45).

mod aggregate;
mod arith;
mod atomic;
mod bits;
mod call;
mod cast;
mod constant;
mod discriminant;
mod dst;
mod float;
mod intrinsic;
mod isa;
mod landing;
mod locals;
mod memory;
mod place;
mod pointer;
mod statement;
mod terminator;
mod types;
mod unit;
mod vector;

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{Block, Function, InstBuilder, UserFuncName, types as ir_types};
use cranelift_codegen::isa::{TargetFrontendConfig, TargetIsa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use instance::abi::AbiRecords;
use instance::body::{Body, BodyKind, Code};
use instance::key::Options;
use instance::mir::SourceLoc;
use instance::record::InstanceBody;
use receipt::capability::{Capability, capability_for_generate_construct};

use crate::abi::CallSignature;
use crate::record::CodeRecord;

pub(crate) use landing::CATCH_TAG;
pub(crate) use memory::Local;
pub(crate) use types::{pair_types, register_type, scalar_type};

/// The result of a lowering step: the capability that owns the construct.
pub(crate) type Lowered<T> = Result<T, Capability>;

/// The callees of one function that no body symbol names.
pub(super) struct Imports {
    pub(super) runtime: Vec<&'static str>,
    pub(super) thunks: Vec<crate::variadic::Thunk>,
}

/// The capability of a construct with no lowering in this crate.
#[track_caller]
pub(crate) fn unsupported() -> Capability {
    capability_for_generate_construct("unknown")
}

/// The capability of a construct named in the D45 table.
pub(super) fn construct(name: &str) -> Capability {
    capability_for_generate_construct(name)
}

/// `generate.unknown` unless the condition holds.
#[track_caller]
pub(crate) fn ensure(condition: bool) -> Lowered<()> {
    if condition {
        Ok(())
    } else {
        Err(unsupported())
    }
}

/// The state of lowering one function.
pub(crate) struct Lowerer<'a> {
    pub(super) builder: FunctionBuilder<'a>,
    pub(super) body: &'a Body,
    pub(super) abis: AbiRecords,
    pub(super) code: &'a Code,
    pub(super) config: TargetFrontendConfig,
    pub(super) signature: &'a CallSignature,
    pub(super) locals: Vec<Local>,
    pub(super) blocks: Vec<Block>,
    /// The exception object of the landing pad that runs a cleanup.
    pub(super) exception: Variable,
    /// Runtime functions, named by the index in namespace 2.
    pub(super) runtime: Vec<&'static str>,
    /// Variadic thunks, named by the index in namespace 4.
    pub(super) thunks: Vec<crate::variadic::Thunk>,
    srclocs: &'a [SourceLoc],
}

/// Lowers one instance to its code record.
pub(crate) fn generate(
    body: InstanceBody,
    abis: AbiRecords,
    options: Options,
) -> Lowered<CodeRecord> {
    let body = body.into_body();
    let isa = isa::target_isa(&body, options)?;
    match &body.kind {
        BodyKind::Static(data) => unit::static_record(&body, *data),
        BodyKind::Function(code) | BodyKind::Shim(code) => {
            compile(&body, code, abis, &*isa, options.debug_lines)
        }
    }
}

fn collect_srclocs(code: &Code) -> Vec<SourceLoc> {
    let mut locs = Vec::new();
    for block in &code.blocks {
        let statements = block.statements.iter().map(|statement| statement.loc);
        for loc in statements.chain([block.terminator.loc]) {
            push_srcloc(&mut locs, loc);
        }
    }
    locs
}

fn push_srcloc(locs: &mut Vec<SourceLoc>, loc: SourceLoc) {
    if !locs.contains(&loc) {
        locs.push(loc);
    }
}

fn compile_to_context(
    body: &Body,
    code: &Code,
    abis: AbiRecords,
    isa: &dyn TargetIsa,
) -> Lowered<(Context, Imports, Vec<SourceLoc>)> {
    let signature = crate::abi::lower(abis.get(code.abi).ok_or_else(unsupported)?, &body.layouts)?;
    let srclocs = collect_srclocs(code);
    let mut func =
        Function::with_name_signature(UserFuncName::user(3, 0), signature.signature.clone());
    let mut frontend = FunctionBuilderContext::new();
    let mut builder = FunctionBuilder::new(&mut func, &mut frontend);
    let exception = builder.declare_var(ir_types::I64);
    let lowerer = Lowerer {
        builder,
        body,
        abis,
        code,
        config: isa.frontend_config(),
        signature: &signature,
        locals: Vec::new(),
        blocks: Vec::new(),
        exception,
        runtime: Vec::new(),
        thunks: Vec::new(),
        srclocs: &srclocs,
    };
    let imports = lowerer.run()?;
    let mut context = Context::for_function(func);
    context
        .compile(isa, &mut ControlPlane::default())
        .map_err(|_| unsupported())?;
    Ok((context, imports, srclocs))
}

fn compile(
    body: &Body,
    code: &Code,
    abis: AbiRecords,
    isa: &dyn TargetIsa,
    debug_lines: bool,
) -> Lowered<CodeRecord> {
    let (context, imports, srclocs) = compile_to_context(body, code, abis, isa)?;
    let compiled = context.compiled_code().ok_or_else(unsupported)?;
    let lines = debug_lines.then_some(srclocs.as_slice());
    unit::function_record(
        &unit::Function {
            body,
            func: &context.func,
            compiled,
            imports: &imports,
            lines,
        },
        isa,
    )
}

#[cfg(test)]
fn compile_one(
    body: &Body,
    abi: AbiRecords,
    isa: &dyn TargetIsa,
) -> Lowered<(Context, Imports, Vec<SourceLoc>)> {
    match &body.kind {
        BodyKind::Function(code) | BodyKind::Shim(code) => compile_to_context(body, code, abi, isa),
        BodyKind::Static(_) => Err(construct("global-access")),
    }
}

#[cfg(test)]
pub(crate) fn generate_many(
    items: Vec<(InstanceBody, AbiRecords)>,
    options: Options,
) -> Lowered<CodeRecord> {
    if items.is_empty() {
        return Err(unsupported());
    }
    let mut bodies = Vec::with_capacity(items.len());
    let mut abis = Vec::with_capacity(items.len());
    for (body, abi) in items {
        bodies.push(body.into_body());
        abis.push(abi);
    }
    let first = bodies.first().ok_or_else(unsupported)?;
    let isa = isa::target_isa(first, options)?;
    let mut compiled_items = Vec::with_capacity(bodies.len());
    for (body, abi) in bodies.iter().zip(abis) {
        compiled_items.push(compile_one(body, abi, &*isa)?);
    }
    let mut functions = Vec::with_capacity(compiled_items.len());
    for (body, (context, imports, srclocs)) in bodies.iter().zip(&compiled_items) {
        let compiled = context.compiled_code().ok_or_else(unsupported)?;
        let lines = options.debug_lines.then_some(srclocs.as_slice());
        functions.push(unit::Function {
            body,
            func: &context.func,
            compiled,
            imports,
            lines,
        });
    }
    unit::functions_record(&functions, &*isa)
}

impl Lowerer<'_> {
    /// Lowers the whole function and returns the imports it calls.
    fn run(mut self) -> Lowered<Imports> {
        self.entry()?;
        self.blocks()?;
        let Lowerer {
            mut builder,
            config,
            runtime,
            thunks,
            ..
        } = self;
        builder.seal_all_blocks();
        builder.finalize(config);
        Ok(Imports { runtime, thunks })
    }

    fn entry(&mut self) -> Lowered<()> {
        let entry = self.builder.create_block();
        self.builder.append_block_params_for_function_params(entry);
        self.builder.switch_to_block(entry);
        let none = self.builder.ins().iconst(ir_types::I64, 0);
        self.builder.def_var(self.exception, none);
        self.declare_locals()?;
        self.define_params(entry)?;
        self.blocks = self
            .code
            .blocks
            .iter()
            .map(|_| self.builder.create_block())
            .collect();
        let first = *self.blocks.first().ok_or_else(unsupported)?;
        self.builder.ins().jump(first, &[]);
        Ok(())
    }

    fn set_source(&mut self, loc: SourceLoc) -> Lowered<()> {
        let index = self
            .srclocs
            .iter()
            .position(|candidate| *candidate == loc)
            .ok_or_else(unsupported)?;
        let bits = u32::try_from(index + 1).map_err(|_| construct("line-info"))?;
        self.builder
            .set_srcloc(cranelift_codegen::ir::SourceLoc::new(bits));
        Ok(())
    }

    fn blocks(&mut self) -> Lowered<()> {
        let code = self.code;
        for (index, block) in code.blocks.iter().enumerate() {
            let target = *self.blocks.get(index).ok_or_else(unsupported)?;
            self.builder.switch_to_block(target);
            self.statements(&block.statements)?;
            self.set_source(block.terminator.loc)?;
            self.terminator(&block.terminator.kind)?;
        }
        Ok(())
    }
}
