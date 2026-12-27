//! Lowering of one B5 instance to Cranelift IR (S1 task 14).
//!
//! Unaddressed primitive scalar locals map to SSA variables of their exact
//! width, while addressed, projected, `ScalarPair` and sized memory locals use
//! explicit Cranelift stack slots. A construct without a lowering returns the
//! capability that owns it, or `generate.unknown` (D45). Unwinding calls,
//! `Resume` and `.eh_frame` with `.gcc_except_table` lower on Linux `x86-64` (D18).

mod aggregate;
mod apple;
mod arithmetic;
mod bulk;
mod cast;
mod cast_abi;
mod compiler_rt;
mod debug;
mod debug_emit;
mod discriminant;
mod index;
mod intrinsic;
mod locals;
mod memory;
mod params;
mod place;
mod target_format;
mod target_isa;
mod terminator;
mod unit;
mod unwind;
mod unwind_call;
mod value;

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{
    Block, Function, InstBuilder, MemFlagsData, StackSlot, StackSlotData, StackSlotKind, Type,
    UserFuncName, Value, types,
};
use cranelift_codegen::isa::{CallConv, TargetIsa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use instance::abi::AbiRecords;
use instance::body::{Body, BodyKind, Code};
use instance::key::Options;
use instance::layout::{Layout, LayoutId, Repr, Scalar};
use instance::mir::{Operand, Place, SourceLoc, Statement, StatementKind};
use instance::record::InstanceBody;
use receipt::capability::{Capability, capability_for_generate_construct};

use self::debug::DebugLocs;
use self::target_format::CompilationTarget;
pub(crate) use self::target_format::format_for_triple;
use crate::abi::{CallSignature, Passing};
use crate::record::CodeRecord;

/// The result of a lowering step: the capability that owns the construct.
pub(crate) type Lowered<T> = Result<T, Capability>;

/// The capability of a construct with no lowering in this crate.
pub(crate) fn unsupported() -> Capability {
    capability_for_generate_construct("unknown")
}

/// The Cranelift user-name namespace for references to leaf allocations.
pub(super) const ALLOCATION_NAMESPACE: u32 = 2;

/// The Cranelift register type of one primitive scalar.
pub(super) fn scalar_value_type(scalar: Scalar) -> Lowered<Type> {
    Ok(match scalar {
        Scalar::Int { bits: 8, .. } => types::I8,
        Scalar::Int { bits: 16, .. } => types::I16,
        Scalar::Int { bits: 32, .. } => types::I32,
        Scalar::Int { bits: 64, .. } | Scalar::Pointer => types::I64,
        Scalar::Int { bits: 128, .. } => types::I128,
        Scalar::Float { bits: 32 } => types::F32,
        Scalar::Float { bits: 64 } => types::F64,
        Scalar::Int { .. } | Scalar::Float { .. } => return Err(unsupported()),
    })
}

/// The register type of a scalar layout, or `None` for any other layout.
pub(crate) fn scalar_type(layout: &Layout) -> Lowered<Option<Type>> {
    match layout.repr {
        Repr::Scalar(scalar) => scalar_value_type(scalar).map(Some),
        Repr::ScalarPair(first, second) => {
            scalar_value_type(first)?;
            scalar_value_type(second)?;
            Ok(None)
        }
        Repr::Memory(_) | Repr::Vector { .. } => Ok(None),
    }
}

/// How one MIR local is represented in Cranelift IR.
#[derive(Clone, Copy)]
pub(super) enum LocalStorage {
    ZeroSized,
    Var(Variable),
    Slot(StackSlot),
    AlignedSlot { slot: StackSlot, align: u64 },
    External(Value),
}

/// The state of lowering one function.
struct Lowerer<'a> {
    builder: FunctionBuilder<'a>,
    body: &'a Body,
    abis: AbiRecords,
    code: &'a Code,
    locals: Vec<LocalStorage>,
    blocks: Vec<Block>,
    ret: Passing,
    default_call_conv: CallConv,
    target_triple: target_lexicon::Triple,
    windows_x86_64_compiler_rt: bool,
    supports_unwind: bool,
    exc_ptr_slot: Option<StackSlot>,
    debug_locs: Option<DebugLocs>,
}

/// Lowers one instance to its code record.
pub(crate) fn generate(
    body: InstanceBody,
    abis: AbiRecords,
    options: Options,
) -> Lowered<CodeRecord> {
    generate_body(&body.into_body(), abis, options)
}

/// Lowers an unboxed instance body to its code record.
pub(crate) fn generate_body(
    body: &Body,
    abis: AbiRecords,
    options: Options,
) -> Lowered<CodeRecord> {
    let target = target_format::compilation_target(body)?;
    match &body.kind {
        BodyKind::Static(data) => unit::static_record(body, *data, target.format),
        BodyKind::Function(code) | BodyKind::Shim(code) => {
            let isa = target_isa::build(body, &target.triple, options)?;
            compile(body, code, abis, &*isa, &target, options.debug_lines)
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
) -> Lowered<CodeRecord> {
    let record = abis.get(code.abi).ok_or_else(unsupported)?;
    let emit_unwind =
        unwind_call::check_function_unwind(record, code, &abis, target.supports_unwind())?;
    let default_call_conv = isa.default_call_conv();
    let signature = crate::abi::lower(record, &body.layouts, default_call_conv, &target.triple)?;
    let (func, debug_locs) =
        lower_ir_function(body, code, abis, isa, target, &signature, debug_lines)?;
    let mut context = Context::for_function(func);
    context
        .compile(isa, &mut ControlPlane::default())
        .map_err(|_| unsupported())?;
    let compiled = context.compiled_code().ok_or_else(unsupported)?;
    unit::function_record(
        body,
        &context.func,
        compiled,
        target.format,
        debug_locs.as_ref(),
        emit_unwind.then_some(isa),
    )
}

fn lower_ir_function(
    body: &Body,
    code: &Code,
    abis: AbiRecords,
    isa: &dyn TargetIsa,
    target: &CompilationTarget,
    signature: &CallSignature,
    debug_lines: bool,
) -> Lowered<(Function, Option<DebugLocs>)> {
    let func_name = UserFuncName::user(1, 0);
    let mut func = Function::with_name_signature(func_name, signature.signature.clone());
    let mut frontend = FunctionBuilderContext::new();
    let mut lowerer = Lowerer {
        builder: FunctionBuilder::new(&mut func, &mut frontend),
        body,
        abis,
        code,
        locals: Vec::new(),
        blocks: Vec::new(),
        ret: signature.ret,
        default_call_conv: isa.default_call_conv(),
        target_triple: target.triple.clone(),
        windows_x86_64_compiler_rt: target.is_windows_x86_64(),
        supports_unwind: target.supports_unwind(),
        exc_ptr_slot: None,
        debug_locs: debug_lines.then(DebugLocs::new),
    };
    lowerer.init_entry_source_loc()?;
    lowerer.declare_locals(signature)?;
    lowerer.entry(signature)?;
    lowerer.blocks()?;
    lowerer.builder.seal_all_blocks();
    lowerer.builder.finalize(isa.frontend_config());
    let debug_locs = lowerer.debug_locs;
    Ok((func, debug_locs))
}

pub(super) fn create_stack_slot(
    builder: &mut FunctionBuilder<'_>,
    size_bytes: u64,
    align_bytes: u64,
) -> Lowered<StackSlot> {
    if !align_bytes.is_power_of_two() {
        return Err(unsupported());
    }
    let align_shift = u8::try_from(align_bytes.trailing_zeros()).map_err(|_| unsupported())?;
    let size = u32::try_from(size_bytes.max(1)).map_err(|_| unsupported())?;
    let data = StackSlotData::new(StackSlotKind::ExplicitSlot, size, align_shift);
    Ok(builder.create_sized_stack_slot(data))
}

impl Lowerer<'_> {
    fn init_entry_source_loc(&mut self) -> Lowered<()> {
        if self.debug_locs.is_some() {
            let loc = debug::entry_loc(self.code)?;
            self.set_source_loc(loc)?;
        }
        Ok(())
    }

    fn set_source_loc(&mut self, loc: SourceLoc) -> Lowered<()> {
        if let Some(table) = &mut self.debug_locs {
            let ir_loc = table.record(loc)?;
            self.builder.set_srcloc(ir_loc);
        }
        Ok(())
    }

    pub(super) fn place_layout(&self, place: &Place) -> Lowered<LayoutId> {
        self.code.place_layout(place).ok_or_else(unsupported)
    }

    pub(super) fn operand_layout(&self, operand: &Operand) -> Lowered<LayoutId> {
        let found = self.code.operand_layout(self.body, operand);
        found.ok_or_else(unsupported)
    }

    pub(super) fn load_mem(&mut self, ty: Type, addr: Value, offset: i32) -> Value {
        let flags = MemFlagsData::new();
        self.builder.ins().load(ty, flags, addr, offset)
    }

    pub(super) fn store_mem(&mut self, value: Value, addr: Value, offset: i32) {
        let flags = MemFlagsData::new();
        self.builder.ins().store(flags, value, addr, offset);
    }

    pub(super) fn stack_slot_addr(&mut self, slot: StackSlot) -> Value {
        self.builder.ins().stack_addr(types::I64, slot, 0)
    }

    pub(super) fn aligned_slot_addr(&mut self, slot: StackSlot, align: u64) -> Lowered<Value> {
        let raw = self.stack_slot_addr(slot);
        align_runtime_address(self, raw, align)
    }

    fn declare_locals(&mut self, signature: &CallSignature) -> Lowered<()> {
        let on_stack = locals::stack_locals(self.body, self.code)?;
        for (index, id) in self.code.locals.iter().copied().enumerate() {
            let force = on_stack.get(index).copied().unwrap_or(false);
            let indirect = params::indirect_memory_local(signature, index);
            let storage =
                locals::declare_argument_local(&mut self.builder, self.body, id, force, indirect)?;
            self.locals.push(storage);
        }
        if unwind_call::needs_exc_slot(self.code) {
            self.exc_ptr_slot = Some(create_stack_slot(&mut self.builder, 8, 8)?);
        }
        Ok(())
    }

    fn entry(&mut self, signature: &CallSignature) -> Lowered<()> {
        let arg_count = usize::try_from(self.code.arg_count).map_err(|_| unsupported())?;
        if arg_count != signature.args.len() {
            return Err(unsupported());
        }
        let entry = self.builder.create_block();
        self.builder.append_block_params_for_function_params(entry);
        self.builder.switch_to_block(entry);
        params::define_params(self, signature, entry)?;
        if let Some(slot) = self.exc_ptr_slot {
            let zero = self.builder.ins().iconst(types::I64, 0);
            let addr = self.stack_slot_addr(slot);
            self.store_mem(zero, addr, 0);
        }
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

    fn define_local(&mut self, index: usize, value: Value, ty: Type) -> Lowered<()> {
        if self.builder.func.dfg.value_type(value) != ty {
            return Err(unsupported());
        }
        let storage = self.locals.get(index).copied().ok_or_else(unsupported)?;
        match storage {
            LocalStorage::Var(var) => self
                .builder
                .try_def_var(var, value)
                .map_err(|_| unsupported()),
            LocalStorage::Slot(slot) => {
                let addr = self.stack_slot_addr(slot);
                self.store_mem(value, addr, 0);
                Ok(())
            }
            LocalStorage::AlignedSlot { slot, align } => {
                let addr = self.aligned_slot_addr(slot, align)?;
                self.store_mem(value, addr, 0);
                Ok(())
            }
            LocalStorage::ZeroSized | LocalStorage::External(_) => Err(unsupported()),
        }
    }

    fn blocks(&mut self) -> Lowered<()> {
        let code = self.code;
        for (index, block) in code.blocks.iter().enumerate() {
            let target = *self.blocks.get(index).ok_or_else(unsupported)?;
            self.builder.switch_to_block(target);
            lower_statements(self, &block.statements)?;
            self.set_source_loc(block.terminator.loc)?;
            self.terminator(&block.terminator.kind)?;
        }
        Ok(())
    }

    fn statement(&mut self, statement: &Statement) -> Lowered<()> {
        match &statement.kind {
            StatementKind::Assign { place, value } => memory::assign_statement(self, place, value),
            StatementKind::Assume(_) => Ok(()),
            StatementKind::SetDiscriminant { place, variant } => {
                discriminant::set_discriminant(self, place, *variant)
            }
            StatementKind::CopyNonOverlapping {
                source,
                destination,
                count,
            } => bulk::copy_non_overlapping(self, source, destination, count),
        }
    }
}

/// Allocates temporary memory with its required alignment, padding over-aligned
/// storage and aligning its runtime address when Cranelift's slot alignment limit is too low.
fn temporary_memory_address(lowerer: &mut Lowerer<'_>, size: u64, align: u64) -> Lowered<Value> {
    if !align.is_power_of_two() {
        return Err(unsupported());
    }
    if align <= 16 {
        let slot = create_stack_slot(&mut lowerer.builder, size, align)?;
        return Ok(lowerer.stack_slot_addr(slot));
    }
    let padded_size = size.checked_add(align - 1).ok_or_else(unsupported)?;
    let slot = create_stack_slot(&mut lowerer.builder, padded_size, 16)?;
    let raw = lowerer.stack_slot_addr(slot);
    align_runtime_address(lowerer, raw, align)
}

fn align_runtime_address(lowerer: &mut Lowerer<'_>, raw: Value, align: u64) -> Lowered<Value> {
    if !align.is_power_of_two() {
        return Err(unsupported());
    }
    let padding = place::iconst_u64(lowerer, align - 1)?;
    let padded = lowerer.builder.ins().iadd(raw, padding);
    let mask = place::iconst_u64(lowerer, !(align - 1))?;
    Ok(lowerer.builder.ins().band(padded, mask))
}

fn lower_statements(lowerer: &mut Lowerer<'_>, statements: &[Statement]) -> Lowered<()> {
    for statement in statements {
        lowerer.set_source_loc(statement.loc)?;
        lowerer.statement(statement)?;
    }
    Ok(())
}
