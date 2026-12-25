//! Lowering of one B5 instance to Cranelift IR (S1 task 14).
//! Unaddressed primitive scalar locals map to SSA variables of their exact
//! width, while addressed, projected, `ScalarPair` and sized memory locals use
//! explicit Cranelift stack slots. A construct without a lowering returns the
//! capability that owns it, or `generate.unknown` (D45). Calls are lowered
//! only when they cannot unwind, because no unwind rows are written.

mod aggregate;
mod memory;
mod place;
mod target_isa;
mod terminator;
mod unit;
mod value;

use cranelift_codegen::Context;
use cranelift_codegen::control::ControlPlane;
use cranelift_codegen::ir::{
    Block, Function, InstBuilder, MemFlags, StackSlot, StackSlotData, StackSlotKind, Type,
    UserFuncName, Value, types,
};
use cranelift_codegen::isa::{CallConv, TargetIsa};
use cranelift_frontend::{FunctionBuilder, FunctionBuilderContext, Variable};
use instance::abi::AbiRecords;
use instance::body::{Body, BodyKind, Code};
use instance::key::Options;
use instance::layout::{Layout, LayoutId, Repr, Scalar, Tail};
use instance::mir::{Statement, StatementKind};
use instance::record::InstanceBody;
use object::Architecture as ObjectArchitecture;
use object::macho;
use receipt::capability::{Capability, capability_for_generate_construct};
use target_lexicon::{
    Aarch64Architecture, Architecture, BinaryFormat, DeploymentTarget, Environment,
    OperatingSystem, PointerWidth, Triple,
};

use crate::abi::CallSignature;
use crate::record::{CodeRecord, MachOTarget, ObjectFormat};

/// The result of a lowering step: the capability that owns the construct.
pub(crate) type Lowered<T> = Result<T, Capability>;

/// The capability of a construct with no lowering in this crate.
pub(crate) fn unsupported() -> Capability {
    capability_for_generate_construct("unknown")
}

/// The Cranelift register type of one primitive scalar.
pub(super) fn scalar_value_type(scalar: Scalar) -> Lowered<Type> {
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
}

/// The state of lowering one function.
struct Lowerer<'a> {
    builder: FunctionBuilder<'a>,
    body: &'a Body,
    abis: AbiRecords,
    code: &'a Code,
    locals: Vec<LocalStorage>,
    blocks: Vec<Block>,
    ret: Option<Type>,
    default_call_conv: CallConv,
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
    let target = compilation_target(&body)?;
    match &body.kind {
        BodyKind::Static(data) => unit::static_record(&body, *data, target.format),
        BodyKind::Function(code) | BodyKind::Shim(code) => {
            let isa = target_isa::build(&body, &target.triple, options)?;
            compile(&body, code, abis, &*isa, target.format)
        }
    }
}

struct CompilationTarget {
    triple: Triple,
    format: ObjectFormat,
}

fn compilation_target(body: &Body) -> Lowered<CompilationTarget> {
    let triple = body
        .target
        .triple
        .parse::<Triple>()
        .map_err(|_| unsupported())?;
    if triple.pointer_width() != Ok(PointerWidth::U64) {
        return Err(unsupported());
    }
    let aarch64 = matches!(
        triple.architecture,
        Architecture::Aarch64(Aarch64Architecture::Aarch64)
    );
    let format = object_format(&triple, aarch64)?;
    Ok(CompilationTarget { triple, format })
}

fn object_format(triple: &Triple, aarch64: bool) -> Lowered<ObjectFormat> {
    match triple.binary_format {
        BinaryFormat::Elf => elf_format(triple, aarch64),
        BinaryFormat::Macho => macho_object_format(triple, aarch64),
        BinaryFormat::Coff => coff_format(triple, aarch64),
        _ => Err(unsupported()),
    }
}

fn elf_format(triple: &Triple, aarch64: bool) -> Lowered<ObjectFormat> {
    if triple.architecture == Architecture::X86_64 {
        return Ok(ObjectFormat::ELF_X86_64);
    }
    if aarch64 {
        return Ok(ObjectFormat::ELF_AARCH64);
    }
    Err(unsupported())
}

fn macho_object_format(triple: &Triple, aarch64: bool) -> Lowered<ObjectFormat> {
    let architecture = if triple.architecture == Architecture::X86_64 {
        ObjectArchitecture::X86_64
    } else if aarch64 {
        ObjectArchitecture::Aarch64
    } else {
        return Err(unsupported());
    };
    macho_format(architecture, triple)
}

fn coff_format(triple: &Triple, aarch64: bool) -> Lowered<ObjectFormat> {
    match (triple.architecture, aarch64) {
        (Architecture::X86_64, _) => Ok(ObjectFormat::COFF_X86_64),
        (_, true) => Ok(ObjectFormat::COFF_AARCH64),
        _ => Err(unsupported()),
    }
}

fn macho_format(architecture: ObjectArchitecture, triple: &Triple) -> Lowered<ObjectFormat> {
    let target = apple_target(triple).ok_or_else(unsupported)?;
    Ok(ObjectFormat::macho(architecture, target))
}

fn apple_target(triple: &Triple) -> Option<MachOTarget> {
    let platform = apple_platform(triple)?;
    let deployment = apple_deployment(triple.operating_system);
    Some(MachOTarget::new(platform, apple_version(deployment)))
}

fn apple_deployment(os: OperatingSystem) -> Option<DeploymentTarget> {
    use OperatingSystem as Os;
    match os {
        Os::Darwin(version)
        | Os::MacOSX(version)
        | Os::IOS(version)
        | Os::TvOS(version)
        | Os::VisionOS(version)
        | Os::WatchOS(version)
        | Os::XROS(version) => version,
        _ => None,
    }
}

fn apple_platform(triple: &Triple) -> Option<macho::Platform> {
    use OperatingSystem as Os;
    if matches!(triple.operating_system, Os::Darwin(_) | Os::MacOSX(_)) {
        return Some(macho::PLATFORM_MACOS);
    }
    if triple.environment == Environment::Macabi {
        return Some(macho::PLATFORM_MACCATALYST);
    }
    if matches!(triple.operating_system, Os::IOS(_))
        && matches!(
            triple.architecture,
            Architecture::X86_32(_) | Architecture::X86_64
        )
    {
        return Some(macho::PLATFORM_IOSSIMULATOR);
    }
    match triple.operating_system {
        Os::IOS(_) => Some(simulator_platform(
            macho::PLATFORM_IOS,
            macho::PLATFORM_IOSSIMULATOR,
            triple.environment,
        )),
        Os::TvOS(_) => Some(simulator_platform(
            macho::PLATFORM_TVOS,
            macho::PLATFORM_TVOSSIMULATOR,
            triple.environment,
        )),
        Os::VisionOS(_) | Os::XROS(_) => Some(simulator_platform(
            macho::PLATFORM_XROS,
            macho::PLATFORM_XROSSIMULATOR,
            triple.environment,
        )),
        Os::WatchOS(_) => Some(simulator_platform(
            macho::PLATFORM_WATCHOS,
            macho::PLATFORM_WATCHOSSIMULATOR,
            triple.environment,
        )),
        _ => None,
    }
}

fn simulator_platform(
    device: macho::Platform,
    simulator: macho::Platform,
    environment: Environment,
) -> macho::Platform {
    if environment == Environment::Sim {
        simulator
    } else {
        device
    }
}

fn apple_version(deployment: Option<DeploymentTarget>) -> macho::Version {
    deployment.map_or(macho::Version(0), |version| {
        macho::Version::new(version.major, version.minor, version.patch)
    })
}

fn compile(
    body: &Body,
    code: &Code,
    abis: AbiRecords,
    isa: &dyn TargetIsa,
    format: ObjectFormat,
) -> Lowered<CodeRecord> {
    let record = abis.get(code.abi).ok_or_else(unsupported)?;
    let signature = crate::abi::lower(record, &body.layouts, isa.default_call_conv())?;
    let mut func =
        Function::with_name_signature(UserFuncName::user(1, 0), signature.signature.clone());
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
    };
    lowerer.declare_locals()?;
    lowerer.entry(&signature)?;
    lowerer.blocks()?;
    lowerer.builder.seal_all_blocks();
    lowerer.builder.finalize(isa.frontend_config());
    let mut context = Context::for_function(func);
    context
        .compile(isa, &mut ControlPlane::default())
        .map_err(|_| unsupported())?;
    let compiled = context.compiled_code().ok_or_else(unsupported)?;
    unit::function_record(body, &context.func, compiled, format)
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

fn declare_one_local(
    builder: &mut FunctionBuilder<'_>,
    body: &Body,
    id: LayoutId,
    force_stack: bool,
) -> Lowered<LocalStorage> {
    let layout = body.layouts.get(id).ok_or_else(unsupported)?;
    if matches!(
        layout.repr,
        Repr::Vector { .. } | Repr::Memory(Tail::Slice | Tail::TraitObject)
    ) {
        return Err(unsupported());
    }
    let scalar = scalar_type(layout)?;
    if layout.size == 0 && !force_stack {
        return Ok(LocalStorage::ZeroSized);
    }
    if !force_stack && let Some(ty) = scalar {
        return Ok(LocalStorage::Var(builder.declare_var(ty)));
    }
    let slot = create_stack_slot(builder, layout.size, layout.align)?;
    Ok(LocalStorage::Slot(slot))
}

impl Lowerer<'_> {
    fn declare_locals(&mut self) -> Lowered<()> {
        let on_stack = place::stack_locals(self.body, self.code)?;
        for (index, id) in self.code.locals.iter().copied().enumerate() {
            let force = on_stack.get(index).copied().unwrap_or(false);
            let storage = declare_one_local(&mut self.builder, self.body, id, force)?;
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
                let addr = self.builder.ins().stack_addr(types::I64, slot, 0);
                self.builder.ins().store(MemFlags::new(), value, addr, 0);
                Ok(())
            }
            LocalStorage::ZeroSized => Err(unsupported()),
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
                aggregate::set_discriminant(self, place, *variant)
            }
            StatementKind::CopyNonOverlapping {
                source,
                destination,
                count,
            } => memory::copy_non_overlapping(self, source, destination, count),
        }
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
        lowerer.statement(statement)?;
    }
    Ok(())
}
