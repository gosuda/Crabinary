use object::{Endianness, macho};

use super::{object_bytes, record};

fn build_version(bytes: &[u8]) -> (macho::Platform, (u16, u8, u8)) {
    let file = object::read::macho::MachOFile64::parse(bytes)
        .expect("the emitted bytes parse as a 64-bit Mach-O object");
    let (command, _) = file
        .build_version()
        .expect("the build-version command parses")
        .expect("the object carries a build-version command");
    let platform = command.platform.get(Endianness::Little);
    let version = command.minos.get(Endianness::Little);
    (
        platform,
        (version.major(), version.minor(), version.update()),
    )
}

fn check_macho_objects_use_target_deployment_versions() {
    for (triple, platform, version) in [
        ("x86_64-apple-darwin", macho::PLATFORM_MACOS, (10, 12, 0)),
        ("aarch64-apple-darwin", macho::PLATFORM_MACOS, (11, 0, 0)),
        ("x86_64-apple-ios", macho::PLATFORM_IOSSIMULATOR, (10, 0, 0)),
        ("aarch64-apple-ios", macho::PLATFORM_IOS, (10, 0, 0)),
        (
            "aarch64-apple-ios-sim",
            macho::PLATFORM_IOSSIMULATOR,
            (14, 0, 0),
        ),
    ] {
        let generated = record(triple).expect("Mach-O generation succeeds");
        let bytes = object_bytes(&generated);
        assert_eq!(
            build_version(&bytes),
            (platform, version),
            "target {triple}"
        );
    }
}

#[test]
fn macho_objects_use_target_deployment_versions() {
    check_macho_objects_use_target_deployment_versions();
}
