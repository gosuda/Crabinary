//! Target triple parsing and object-format selection.

use instance::body::Body;
use object::Architecture as ObjectArchitecture;
use object::macho;
use target_lexicon::{
    Aarch64Architecture, Architecture, BinaryFormat, DeploymentTarget, Environment,
    OperatingSystem, PointerWidth, Triple,
};

use super::{Lowered, unsupported};
use crate::record::{MachOTarget, ObjectFormat};

pub(super) struct CompilationTarget {
    pub triple: Triple,
    pub format: ObjectFormat,
}

pub(super) fn compilation_target(body: &Body) -> Lowered<CompilationTarget> {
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
    Ok(CompilationTarget {
        triple,
        format,
    })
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
