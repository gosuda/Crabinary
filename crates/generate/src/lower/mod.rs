//! Lowering of one B5 instance to Cranelift IR (S1 task 14).
//! Each scalar local is one SSA variable of its exact width. A construct
//! without a lowering returns the capability that owns it, or
//! `generate.unknown` (D45). Calls are lowered only when they cannot unwind,
//! because no unwind rows are written.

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
use instance::mir::{Place, Rvalue, Statement, StatementKind};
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

/// The register type of a scalar layout, or `None` for any other layout.
pub(crate) fn scalar_type(layout: &Layout) -> Lowered<Option<Type>> {
    let Repr::Scalar(scalar) = &layout.repr else {
        return Ok(None);
    };
    Ok(Some(match *scalar {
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
    }))
}

/// The state of lowering one function.
struct Lowerer<'a> {
    builder: FunctionBuilder<'a>,
    body: &'a Body,
    abis: AbiRecords,
    code: &'a Code,
    vars: Vec<Option<Variable>>,
    blocks: Vec<Block>,
    ret: Option<Type>,
    default_call_conv: cranelift_codegen::isa::CallConv,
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
            let isa = target_isa(&body, &target.triple, options)?;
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

fn target_isa(body: &Body, triple: &Triple, options: Options) -> Lowered<Arc<dyn TargetIsa>> {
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
    isa::lookup(triple.clone())
        .map_err(|_| unsupported())?
        .finish(settings::Flags::new(flags))
        .map_err(|_| unsupported())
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
        vars: Vec::new(),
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

impl Lowerer<'_> {
    fn declare_locals(&mut self) -> Lowered<()> {
        for id in &self.code.locals {
            let layout = self.body.layouts.get(*id).ok_or_else(unsupported)?;
            let var = scalar_type(layout)?.map(|ty| self.builder.declare_var(ty));
            self.vars.push(var);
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

    fn define_local(
        &mut self,
        index: usize,
        value: cranelift_codegen::ir::Value,
        ty: Type,
    ) -> Lowered<()> {
        let var = self
            .vars
            .get(index)
            .copied()
            .flatten()
            .ok_or_else(unsupported)?;
        if self.builder.func.dfg.value_type(value) != ty {
            return Err(unsupported());
        }
        self.builder
            .try_def_var(var, value)
            .map_err(|_| unsupported())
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
        lowerer.statement(statement)?;
    }
    Ok(())
}

fn assign_statement(lowerer: &mut Lowerer<'_>, place: &Place, value: &Rvalue) -> Lowered<()> {
    if lowerer.is_zero_sized(place)? {
        return Ok(());
    }
    let var = lowerer.scalar_var(place)?;
    let result = lowerer.rvalue(value)?;
    lowerer
        .builder
        .try_def_var(var, result)
        .map_err(|_| unsupported())
}
