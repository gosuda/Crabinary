//! At most one target and one cleared workspace survive between callbacks.
//! Cranelift hides some allocator pools. Limit their input sizes as well as
//! the byte capacities visible through the public API.

use std::mem::{size_of, size_of_val};
use std::sync::Arc;

use cranelift_codegen::Context;
use cranelift_codegen::ir::{AbiParam, Block, Function, RelSourceLoc, UserFuncName, Value};
use cranelift_codegen::isa::TargetIsa;
use cranelift_frontend::FunctionBuilderContext;
use instance::abi::AbiRecords;
use instance::body::{Body, BodyKind, Code, TargetDescriptor};
use instance::key::Options;
use instance::record::InstanceBody;

use super::super::{DebugUnit, LocalStorage};
use super::{
    CodeRecord, CompilationTarget, Job, Lowered, compile_for, fresh, generate_body, generate_in,
    target_format, target_isa,
};

const MAX_BUFFER_BYTES: usize = 256 * 1024;
const MAX_TARGET_BYTES: usize = 4096;
const MAX_BLOCKS: usize = 64;
const MAX_ENTITIES: usize = 4096;

#[derive(Default)]
pub(super) struct Buffers {
    pub(super) locals: Vec<LocalStorage>,
    pub(super) blocks: Vec<Block>,
    pub(super) on_stack: Vec<bool>,
}

struct Machine {
    key: TargetDescriptor,
    options: Options,
    target: CompilationTarget,
    isa: Arc<dyn TargetIsa>,
}

struct Scratch {
    frontend: FunctionBuilderContext,
    context: Context,
    buffers: Buffers,
}

/// Compiler storage owned by one generation attempt. Drop it with the attempt.
/// A fresh generator and a warm generator must return identical records.
#[derive(Default)]
pub struct Generator {
    machine: Option<Box<Machine>>,
    scratch: Option<Box<Scratch>>,
}

impl Generator {
    /// Generate one verified body using the ABI table from the same verification.
    /// A failed translation or unwind discards all retained state.
    ///
    /// # Errors
    ///
    /// Returns the same capability as [`crate::generate`] on refusal.
    pub fn generate(
        &mut self,
        body: &InstanceBody,
        abis: AbiRecords,
        options: Options,
    ) -> Lowered<CodeRecord> {
        self.generate_part(body, abis, options, None)
    }

    pub(crate) fn generate_part(
        &mut self,
        body: &InstanceBody,
        abis: AbiRecords,
        options: Options,
        group: Option<&mut DebugUnit>,
    ) -> Lowered<CodeRecord> {
        let mut attempt = std::mem::take(self);
        let record = attempt.run(body.body(), abis, options, group)?;
        *self = attempt;
        Ok(record)
    }

    fn run(
        &mut self,
        body: &Body,
        abis: AbiRecords,
        options: Options,
        group: Option<&mut DebugUnit>,
    ) -> Lowered<CodeRecord> {
        let code = match &body.kind {
            BodyKind::Function(code) | BodyKind::Shim(code) => code,
            BodyKind::Static(_) => return generate_body(body, abis, options),
        };
        if !fits_target(&body.target) {
            return generate_in(body, abis, options, |job, abis| fresh(job, abis, group));
        }
        let machine = machine_for(&mut self.machine, body, options)?;
        compile_for(
            body,
            code,
            abis,
            options,
            &machine.target,
            &*machine.isa,
            |job, abis| compile(&mut self.scratch, job, abis, group),
        )
    }

    #[cfg(test)]
    pub(crate) fn retained(&self) -> (bool, usize) {
        let slots = self
            .scratch
            .as_ref()
            .map_or(0, |s| s.context.func.layout.block_capacity());
        (self.machine.is_some(), slots)
    }
}

fn fits_target(key: &TargetDescriptor) -> bool {
    let strings = key.triple.len().saturating_add(key.cpu.len());
    let headers = size_of_val(key.features.as_slice());
    let total = key
        .features
        .iter()
        .fold(headers, |n, s| n.saturating_add(s.len()));
    strings.saturating_add(total) <= MAX_TARGET_BYTES
}

fn machine_for<'a>(
    slot: &'a mut Option<Box<Machine>>,
    body: &Body,
    options: Options,
) -> Lowered<&'a Machine> {
    if slot
        .as_ref()
        .is_none_or(|m| m.options != options || m.key != body.target)
    {
        let target = target_format::compilation_target(body)?;
        let isa = target_isa::build(body, &target.triple, options)?;
        *slot = Some(Box::new(Machine {
            key: body.target.clone(),
            options,
            target,
            isa,
        }));
    }
    slot.as_deref().ok_or_else(super::unsupported)
}

fn small_body(code: &Code) -> bool {
    code.blocks.len() < MAX_BLOCKS
        && code.locals.len() <= MAX_ENTITIES
        && code
            .blocks
            .iter()
            .map(|b| b.statements.len())
            .sum::<usize>()
            <= MAX_ENTITIES
}

fn compile(
    slot: &mut Option<Box<Scratch>>,
    job: &Job<'_>,
    abis: AbiRecords,
    group: Option<&mut DebugUnit>,
) -> Lowered<CodeRecord> {
    if !small_body(job.code) {
        return fresh(job, abis, group);
    }
    let state = slot.get_or_insert_with(|| {
        Box::new(Scratch {
            frontend: FunctionBuilderContext::new(),
            context: Context::new(),
            buffers: Buffers::default(),
        })
    });
    let func = &mut state.context.func;
    func.name = UserFuncName::user(1, 0);
    let signature = &job.signature.signature;
    func.signature.clear(signature.call_conv);
    func.signature.params.extend_from_slice(&signature.params);
    func.signature.returns.extend_from_slice(&signature.returns);
    let data = job.lower_into(abis, func, &mut state.frontend, &mut state.buffers)?;
    let small = fits_ir(func);
    let record = job.emit(&mut state.context, &data, group)?;
    if small && fits_ir(&state.context.func) && state.buffer_bytes() <= MAX_BUFFER_BYTES {
        state.context.clear();
    } else {
        *slot = None;
    }
    Ok(record)
}

fn fits_ir(func: &Function) -> bool {
    func.layout.block_capacity() <= MAX_BLOCKS
        && func.dfg.num_blocks() <= MAX_BLOCKS
        && func.dfg.num_values() <= MAX_ENTITIES
        && func.dfg.num_insts() <= MAX_ENTITIES
}

impl Scratch {
    fn buffer_bytes(&self) -> usize {
        let func = &self.context.func;
        let parts = [
            self.buffers.locals.capacity() * size_of::<LocalStorage>(),
            self.buffers.blocks.capacity() * size_of::<Block>(),
            self.buffers.on_stack.capacity() * size_of::<bool>(),
            func.dfg.value_lists.capacity() * size_of::<Value>(),
            func.srclocs.capacity() * size_of::<RelSourceLoc>(),
            func.signature.params.capacity() * size_of::<AbiParam>(),
            func.signature.returns.capacity() * size_of::<AbiParam>(),
        ];
        parts.into_iter().fold(0, usize::saturating_add)
    }
}
