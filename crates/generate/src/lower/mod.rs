//! Lowering of one B5 instance to Cranelift IR (S1 task 14).
//!
//! Unaddressed primitive scalar locals map to SSA variables of their exact
//! width, while addressed, projected, `ScalarPair` and sized memory locals use
//! explicit Cranelift stack slots. A construct without a lowering returns the
//! capability that owns it, or `generate.unknown` (D45). Calls are lowered
//! only when they cannot unwind, because no unwind rows are written.

mod aggregate;
mod apple;
mod arithmetic;
mod bulk;
mod cast;
mod compiler_rt;
mod discriminant;
mod index;
mod locals;
mod memory;
mod place;
mod target_format;
mod target_isa;
mod terminator;
mod unit;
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
use instance::layout::{Layout, LayoutId, Repr, Scalar, Tail};
use instance::mir::{LocalId, Operand, Place, Statement, StatementKind};
use instance::record::InstanceBody;
use receipt::capability::{Capability, capability_for_generate_construct};

use self::target_format::CompilationTarget;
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
}

/// Lowers one instance to its code record.
pub(crate) fn generate(
    body: InstanceBody,
    abis: AbiRecords,
    options: Options,
) -> Lowered<CodeRecord> {
    let body = body.into_body();
    if options.debug_lines {
        return Err(capability_for_generate_construct("line-info"));
    }
    let target = target_format::compilation_target(&body)?;
    match &body.kind {
        BodyKind::Static(data) => unit::static_record(&body, *data, target.format),
        BodyKind::Function(code) | BodyKind::Shim(code) => {
            let isa = target_isa::build(&body, &target.triple, options)?;
            compile(&body, code, abis, &*isa, &target)
        }
    }
}

fn compile(
    body: &Body,
    code: &Code,
    abis: AbiRecords,
    isa: &dyn TargetIsa,
    target: &CompilationTarget,
) -> Lowered<CodeRecord> {
    let record = abis.get(code.abi).ok_or_else(unsupported)?;
    let default_call_conv = isa.default_call_conv();
    let signature = crate::abi::lower(record, &body.layouts, default_call_conv, &target.triple)?;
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
        default_call_conv,
        target_triple: target.triple.clone(),
        windows_x86_64_compiler_rt: target.is_windows_x86_64(),
    };
    lowerer.declare_locals(&signature)?;
    lowerer.entry(&signature)?;
    lowerer.blocks()?;
    lowerer.builder.seal_all_blocks();
    lowerer.builder.finalize(isa.frontend_config());
    let mut context = Context::for_function(func);
    context
        .compile(isa, &mut ControlPlane::default())
        .map_err(|_| unsupported())?;
    let compiled = context.compiled_code().ok_or_else(unsupported)?;
    unit::function_record(body, &context.func, compiled, target.format)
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

fn checked_local_layout(body: &Body, id: LayoutId) -> Lowered<&Layout> {
    let layout = body.layouts.get(id).ok_or_else(unsupported)?;
    match layout.repr {
        Repr::Vector { .. } | Repr::Memory(Tail::Slice | Tail::TraitObject) => Err(unsupported()),
        Repr::Scalar(_) | Repr::ScalarPair(_, _) | Repr::Memory(Tail::Sized) => Ok(layout),
    }
}

fn declare_one_local(
    builder: &mut FunctionBuilder<'_>,
    body: &Body,
    id: LayoutId,
    force_stack: bool,
) -> Lowered<LocalStorage> {
    let layout = checked_local_layout(body, id)?;
    let scalar = scalar_type(layout)?;
    if !force_stack {
        if layout.size == 0 {
            return Ok(LocalStorage::ZeroSized);
        }
        if let Some(ty) = scalar {
            return Ok(LocalStorage::Var(builder.declare_var(ty)));
        }
    }
    let slot = create_stack_slot(builder, layout.size, layout.align)?;
    Ok(LocalStorage::Slot(slot))
}

fn declare_argument_local(
    builder: &mut FunctionBuilder<'_>,
    body: &Body,
    id: LayoutId,
    force_stack: bool,
    indirect: bool,
) -> Lowered<LocalStorage> {
    if indirect {
        return Ok(LocalStorage::ZeroSized);
    }
    declare_one_local(builder, body, id, force_stack)
}

impl Lowerer<'_> {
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

    fn declare_locals(&mut self, signature: &CallSignature) -> Lowered<()> {
        let on_stack = locals::stack_locals(self.body, self.code)?;
        for (index, id) in self.code.locals.iter().copied().enumerate() {
            let force = on_stack.get(index).copied().unwrap_or(false);
            let indirect = indirect_argument_local(signature, index);
            let storage =
                declare_argument_local(&mut self.builder, self.body, id, force, indirect)?;
            self.locals.push(storage);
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
            LocalStorage::ZeroSized | LocalStorage::External(_) => Err(unsupported()),
        }
    }

    fn blocks(&mut self) -> Lowered<()> {
        let code = self.code;
        for (index, block) in code.blocks.iter().enumerate() {
            let target = *self.blocks.get(index).ok_or_else(unsupported)?;
            self.builder.switch_to_block(target);
            lower_statements(self, &block.statements)?;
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

fn define_params(
    lowerer: &mut Lowerer<'_>,
    signature: &CallSignature,
    entry: Block,
) -> Lowered<()> {
    let mut params = lowerer.builder.block_params(entry).to_vec().into_iter();
    for (index, passing) in signature.args.iter().copied().enumerate() {
        define_param(lowerer, &mut params, index, passing)?;
    }
    Ok(())
}

fn define_param(
    lowerer: &mut Lowerer<'_>,
    params: &mut std::vec::IntoIter<Value>,
    index: usize,
    passing: Passing,
) -> Lowered<()> {
    match passing {
        Passing::Ignore => Ok(()),
        Passing::One(ty) => {
            let value = params.next().ok_or_else(unsupported)?;
            lowerer.define_local(index + 1, value, ty)
        }
        Passing::Pair(first_ty, second_ty) => {
            let first = params.next().ok_or_else(unsupported)?;
            let second = params.next().ok_or_else(unsupported)?;
            let local = u32::try_from(index + 1).map_err(|_| unsupported())?;
            let target = Place {
                local: LocalId(local),
                projection: Vec::new(),
            };
            memory::write_pair_place(lowerer, &target, (first, second), (first_ty, second_ty))
        }
        Passing::Indirect { .. } => define_indirect_param(lowerer, params, index),
    }
}

fn define_indirect_param(
    lowerer: &mut Lowerer<'_>,
    params: &mut std::vec::IntoIter<Value>,
    index: usize,
) -> Lowered<()> {
    let source = params.next().ok_or_else(unsupported)?;
    let local = u32::try_from(index + 1).map_err(|_| unsupported())?;
    let index = usize::try_from(local).map_err(|_| unsupported())?;
    let storage = lowerer.locals.get_mut(index).ok_or_else(unsupported)?;
    if !matches!(storage, LocalStorage::ZeroSized) {
        return Err(unsupported());
    }
    *storage = LocalStorage::External(source);
    Ok(())
}

fn indirect_argument_local(signature: &CallSignature, local_index: usize) -> bool {
    if local_index == 0 {
        return false;
    }
    signature
        .args
        .get(local_index - 1)
        .is_some_and(|passing| matches!(passing, Passing::Indirect { .. }))
}

fn lower_statements(lowerer: &mut Lowerer<'_>, statements: &[Statement]) -> Lowered<()> {
    for statement in statements {
        lowerer.statement(statement)?;
    }
    Ok(())
}
