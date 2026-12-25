use object::macho;
use target_lexicon::{Architecture, DeploymentTarget, Environment, OperatingSystem, Triple};

use crate::record::{MachOTarget, MachOVersionCommand};

pub(super) fn target(triple: &Triple) -> Option<MachOTarget> {
    let platform = apple_platform(triple)?;
    let deployment = apple_deployment(triple.operating_system);
    let version = apple_version(triple, deployment);
    Some(MachOTarget::new(
        platform,
        version,
        apple_command(triple, version),
    ))
}

fn apple_command(triple: &Triple, version: macho::Version) -> MachOVersionCommand {
    if triple.environment == Environment::Macabi {
        return MachOVersionCommand::Build;
    }
    match triple.operating_system {
        OperatingSystem::Darwin(_) | OperatingSystem::MacOSX(_)
            if version_below(version, 10, 14, 0) =>
        {
            MachOVersionCommand::MinMacOS
        }
        OperatingSystem::IOS(_) if version_below(version, 12, 0, 0) => MachOVersionCommand::MinIOS,
        _ => MachOVersionCommand::Build,
    }
}

fn version_below(version: macho::Version, major: u16, minor: u8, patch: u8) -> bool {
    (version.major(), version.minor(), version.update()) < (major, minor, patch)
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

fn apple_version(triple: &Triple, deployment: Option<DeploymentTarget>) -> macho::Version {
    if let Some(version) = deployment {
        return macho::Version::new(version.major, version.minor, version.patch);
    }
    let version = match triple.operating_system {
        OperatingSystem::Darwin(_) | OperatingSystem::MacOSX(_) => macos_version(triple),
        OperatingSystem::IOS(_) => ios_version(triple),
        OperatingSystem::TvOS(_) => tvos_version(triple),
        OperatingSystem::WatchOS(_) => watchos_version(triple),
        OperatingSystem::VisionOS(_) | OperatingSystem::XROS(_) => (1, 0, 0),
        _ => return macho::Version(0),
    };
    macho::Version::new(version.0, version.1, version.2)
}

fn macos_version(triple: &Triple) -> (u16, u8, u8) {
    if matches!(triple.architecture, Architecture::Aarch64(_)) {
        (11, 0, 0)
    } else {
        (10, 12, 0)
    }
}

fn ios_version(triple: &Triple) -> (u16, u8, u8) {
    let aarch64 = matches!(triple.architecture, Architecture::Aarch64(_));
    match triple.environment {
        Environment::Macabi | Environment::Sim if aarch64 => (14, 0, 0),
        Environment::Macabi => (13, 1, 0),
        _ => (10, 0, 0),
    }
}

fn tvos_version(triple: &Triple) -> (u16, u8, u8) {
    if triple.environment == Environment::Sim
        && matches!(triple.architecture, Architecture::Aarch64(_))
    {
        (14, 0, 0)
    } else {
        (10, 0, 0)
    }
}

fn watchos_version(triple: &Triple) -> (u16, u8, u8) {
    if !matches!(triple.architecture, Architecture::Aarch64(_)) {
        return (5, 0, 0);
    }
    if triple.environment == Environment::Sim {
        (7, 0, 0)
    } else {
        (26, 0, 0)
    }
}
