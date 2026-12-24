//! Lowering of one B5 instance to Cranelift IR (S1 task 14).
//!
//! Each scalar local is one SSA variable of its exact width. A construct
//! without a lowering returns the capability that owns it, or
//! `generate.unknown` (D45). Calls are lowered only when they cannot unwind,
//! because no unwind rows are written.

mod cast;
mod constant;
mod terminator;
mod unit;
mod value;

use std::sync::Arc;

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{Block, Function, InstBuilder, Type, UserFuncName, types};
use cranelift_codegen::isa::{self, TargetIsa};
use cranelift_codegen::settings::{self, Configurable};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use instance::abi::AbiRecords;
use instance::body::{Body, BodyKind, Code};
use instance::key::Options;
use instance::layout::{Layout, Repr, Scalar};
use instance::mir::{Place, Rvalue, SourceLoc, Statement, StatementKind};
use instance::record::InstanceBody;
use receipt::capability::{Capability, capability_for_generate_construct};

use crate::abi::CallSignature;
use crate::record::CodeRecord;

const TRIPLE: &str = "x86_64-unknown-linux-gnu";

/// The result of a lowering step: the capability that owns the construct.
pub(crate) type Lowered<T> = Result<T, Capability>;

/// The capability of a construct with no lowering in this crate.
pub(crate) fn unsupported() -> Capability {
    capability_for_generate_construct("unknown")
}

/// The register type of a scalar.
fn scalar_cranelift(scalar: Scalar) -> Lowered<Type> {
    Ok(match scalar {
        Scalar::Int { bits: 8, .. } => types::I8,
        Scalar::Int { bits: 16, .. } => types::I16,
        Scalar::Int { bits: 32, .. } => types::I32,
        Scalar::Int { bits: 64, .. } | Scalar::Pointer => types::I64,
        Scalar::Int { bits: 128, .. } => {
            return Err(capability_for_generate_construct("abi-i128"));
        }
        Scalar::Float { bits: 32 } => types::F32,
        Scalar::Float { bits: 64 } => types::F64,
        Scalar::Int { .. } | Scalar::Float { .. } => return Err(unsupported()),
    })
}

/// The register type of a scalar layout, or `None` for any other layout.
pub(crate) fn scalar_type(layout: &Layout) -> Lowered<Option<Type>> {
    let Repr::Scalar(scalar) = &layout.repr else {
        return Ok(None);
    };
    Ok(Some(scalar_cranelift(*scalar)?))
}

/// The symbol name of the `index`-th allocation shim.
pub(crate) fn alloc_symbol_name(index: u32) -> String {
    format!(".Lcrabinary_alloc_{index}")
}

/// The Cranelift variable(s) holding one local.
#[derive(Clone, Copy)]
pub(crate) enum Var {
    Scalar(Variable),
    Pair(Variable, Variable),
    None,
}

/// The state of lowering one function.
struct Lowerer<'a> {
    builder: FunctionBuilder<'a>,
    body: &'a Body,
    abis: AbiRecords,
    code: &'a Code,
    vars: Vec<Var>,
    blocks: Vec<Block>,
    ret: Option<Type>,
    srclocs: Vec<SourceLoc>,
}

/// Lowers one instance to its code record.
pub(crate) fn generate(
    body: InstanceBody,
    abis: AbiRecords,
    options: Options,
) -> Lowered<CodeRecord> {
    let body = body.into_body();
    match &body.kind {
        BodyKind::Static(data) => unit::static_record(&body, *data),
        BodyKind::Function(code) | BodyKind::Shim(code) => compile(&body, code, abis, options),
    }
}

fn target_isa(body: &Body, options: Options) -> Lowered<Arc<dyn TargetIsa>> {
    if body.target.triple != TRIPLE {
        return Err(unsupported());
    }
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
    isa::lookup_by_name(TRIPLE)
        .map_err(|_| unsupported())?
        .finish(settings::Flags::new(flags))
        .map_err(|_| unsupported())
}

fn collect_srclocs(code: &Code) -> Vec<SourceLoc> {
    let mut locs = Vec::new();
    for block in &code.blocks {
        for statement in &block.statements {
            push_srcloc(&mut locs, statement.loc);
        }
        push_srcloc(&mut locs, block.terminator.loc);
    }
    locs
}

fn push_srcloc(locs: &mut Vec<SourceLoc>, loc: SourceLoc) {
    if !locs.contains(&loc) {
        locs.push(loc);
    }
}

fn compile(body: &Body, code: &Code, abis: AbiRecords, options: Options) -> Lowered<CodeRecord> {
    let isa = target_isa(body, options)?;
    let record = abis.get(code.abi).ok_or_else(unsupported)?;
    let signature = crate::abi::lower(record, &body.layouts)?;
    let srclocs = collect_srclocs(code);
    let mut func =
        Function::with_name_signature(UserFuncName::user(1, 0), signature.signature.clone());
    let mut frontend = FunctionBuilderContext::new();
    let mut lowerer = Lowerer {
        builder: FunctionBuilder::new(&mut func, &mut frontend),
        body,
        abis,
        code,
        vars: Vec::new(),
        blocks: Vec::new(),
        ret: signature.ret,
        srclocs: srclocs.clone(),
    };
    lowerer.declare_locals()?;
    lowerer.entry(&signature)?;
    lowerer.blocks()?;
    lowerer.builder.seal_all_blocks();
    lowerer.builder.finalize(isa.frontend_config());
    finish_compiled(
        body,
        func,
        &*isa,
        options.debug_lines.then_some(srclocs.as_slice()),
    )
}

fn finish_compiled(
    body: &Body,
    func: Function,
    isa: &dyn TargetIsa,
    srclocs: Option<&[SourceLoc]>,
) -> Lowered<CodeRecord> {
    let mut context = Context::for_function(func);
    context
        .compile(isa, &mut ControlPlane::default())
        .map_err(|_| unsupported())?;
    let compiled = context.compiled_code().ok_or_else(unsupported)?;
    let section_len = u64::try_from(compiled.code_buffer().len()).map_err(|_| unsupported())?;
    let debug = srclocs.map(|locs| (locs, section_len));
    unit::function_record(body, &context.func, compiled, debug)
}

impl Lowerer<'_> {
    fn declare_locals(&mut self) -> Lowered<()> {
        for id in &self.code.locals {
            let layout = self.body.layouts.get(*id).ok_or_else(unsupported)?;
            let var = self.declare_local(&layout.repr)?;
            self.vars.push(var);
        }
        Ok(())
    }

    fn declare_local(&mut self, repr: &Repr) -> Lowered<Var> {
        Ok(match repr {
            Repr::Scalar(scalar) => {
                Var::Scalar(self.builder.declare_var(scalar_cranelift(*scalar)?))
            }
            Repr::ScalarPair(first, second) => Var::Pair(
                self.builder.declare_var(scalar_cranelift(*first)?),
                self.builder.declare_var(scalar_cranelift(*second)?),
            ),
            _ => Var::None,
        })
    }

    fn entry(&mut self, signature: &CallSignature) -> Lowered<()> {
        let arg_count = usize::try_from(self.code.arg_count).map_err(|_| unsupported())?;
        if arg_count != signature.args.len() {
            return Err(unsupported());
        }
        let entry = self.builder.create_block();
        self.builder.append_block_params_for_function_params(entry);
        self.builder.switch_to_block(entry);
        define_params(self, signature, entry)?;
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

    fn define_local(
        &mut self,
        index: usize,
        value: cranelift_codegen::ir::Value,
        ty: Type,
    ) -> Lowered<()> {
        let Some(Var::Scalar(var)) = self.vars.get(index).copied() else {
            return Err(unsupported());
        };
        if self.builder.func.dfg.value_type(value) != ty {
            return Err(unsupported());
        }
        self.builder
            .try_def_var(var, value)
            .map_err(|_| unsupported())
    }

    fn set_source(&mut self, loc: SourceLoc) -> Lowered<()> {
        let index = self
            .srclocs
            .iter()
            .position(|candidate| *candidate == loc)
            .ok_or_else(unsupported)?;
        let bits = u32::try_from(index + 1).map_err(|_| unsupported())?;
        self.builder
            .set_srcloc(cranelift_codegen::ir::SourceLoc::new(bits));
        Ok(())
    }

    fn blocks(&mut self) -> Lowered<()> {
        let code = self.code;
        for (index, block) in code.blocks.iter().enumerate() {
            let target = *self.blocks.get(index).ok_or_else(unsupported)?;
            self.builder.switch_to_block(target);
            lower_statements(self, &block.statements)?;
            self.set_source(block.terminator.loc)?;
            self.terminator(&block.terminator.kind)?;
        }
        Ok(())
    }

    fn statement(&mut self, statement: &Statement) -> Lowered<()> {
        match &statement.kind {
            StatementKind::Assign { place, value } => assign_statement(self, place, value),
            StatementKind::Assume(_) => Ok(()),
            StatementKind::SetDiscriminant { .. } | StatementKind::CopyNonOverlapping { .. } => {
                Err(capability_for_generate_construct("memory-access"))
            }
        }
    }

    fn is_zero_sized(&self, place: &instance::mir::Place) -> Lowered<bool> {
        let id = self.code.place_layout(place).ok_or_else(unsupported)?;
        let layout = self.body.layouts.get(id).ok_or_else(unsupported)?;
        Ok(layout.size == 0)
    }
}

fn define_params(
    lowerer: &mut Lowerer<'_>,
    signature: &CallSignature,
    entry: Block,
) -> Lowered<()> {
    let mut params = lowerer.builder.block_params(entry).to_vec().into_iter();
    for (index, ty) in signature.args.iter().enumerate() {
        let Some(ty) = *ty else { continue };
        let value = params.next().ok_or_else(unsupported)?;
        lowerer.define_local(index + 1, value, ty)?;
    }
    Ok(())
}

fn lower_statements(lowerer: &mut Lowerer<'_>, statements: &[Statement]) -> Lowered<()> {
    for statement in statements {
        lowerer.set_source(statement.loc)?;
        lowerer.statement(statement)?;
    }
    Ok(())
}

fn assign_statement(lowerer: &mut Lowerer<'_>, place: &Place, value: &Rvalue) -> Lowered<()> {
    if lowerer.is_zero_sized(place)? {
        return Ok(());
    }
    if let Rvalue::Binary { .. } = value
        && lowerer.pair_var(place).is_ok()
    {
        return assign_pair(lowerer, place, value);
    }
    let var = lowerer.scalar_var(place)?;
    let result = lowerer.rvalue(value)?;
    lowerer
        .builder
        .try_def_var(var, result)
        .map_err(|_| unsupported())
}

fn assign_pair(lowerer: &mut Lowerer<'_>, place: &Place, value: &Rvalue) -> Lowered<()> {
    let Rvalue::Binary { op, left, right } = value else {
        return Err(unsupported());
    };
    let (first, second) = lowerer.pair_var(place)?;
    let (result, overflow) = lowerer.overflow_binary(*op, left, right)?;
    lowerer
        .builder
        .try_def_var(first, result)
        .map_err(|_| unsupported())?;
    lowerer
        .builder
        .try_def_var(second, overflow)
        .map_err(|_| unsupported())
}
