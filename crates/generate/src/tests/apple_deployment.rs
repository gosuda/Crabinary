use object::read::{ObjectSection, ObjectSymbol as _};
use object::{Endianness, Object, macho};

use super::{object_bytes, record, static_record};

fn version_command(bytes: &[u8]) -> (u32, (u16, u8, u8), Option<macho::Platform>) {
    let file = object::read::macho::MachOFile64::parse(bytes)
        .expect("the emitted bytes parse as a 64-bit Mach-O object");
    let mut commands = file.macho_load_commands().expect("the load commands parse");
    while let Some(command) = commands.next().expect("a load command parses") {
        match command.variant().expect("the version command shape parses") {
            object::read::macho::LoadCommandVariant::BuildVersion(command, _) => {
                let version = command.minos.get(Endianness::Little);
                return (
                    macho::LC_BUILD_VERSION.0,
                    (version.major(), version.minor(), version.update()),
                    Some(command.platform.get(Endianness::Little)),
                );
            }
            object::read::macho::LoadCommandVariant::VersionMin(command) => {
                let version = command.version.get(Endianness::Little);
                return (
                    command.cmd.get(Endianness::Little).0,
                    (version.major(), version.minor(), version.update()),
                    None,
                );
            }
            _ => {}
        }
    }
    panic!("the object carries a version command");
}

fn check_macho_objects_use_target_version_commands() {
    for (triple, command, version, platform) in [
        (
            "x86_64-apple-darwin",
            macho::LC_VERSION_MIN_MACOSX.0,
            (10, 12, 0),
            None,
        ),
        (
            "aarch64-apple-darwin",
            macho::LC_BUILD_VERSION.0,
            (11, 0, 0),
            Some(macho::PLATFORM_MACOS),
        ),
        (
            "x86_64-apple-ios",
            macho::LC_VERSION_MIN_IPHONEOS.0,
            (10, 0, 0),
            None,
        ),
        (
            "aarch64-apple-ios",
            macho::LC_VERSION_MIN_IPHONEOS.0,
            (10, 0, 0),
            None,
        ),
        (
            "aarch64-apple-ios-sim",
            macho::LC_BUILD_VERSION.0,
            (14, 0, 0),
            Some(macho::PLATFORM_IOSSIMULATOR),
        ),
        (
            "x86_64-apple-macosx10.13",
            macho::LC_VERSION_MIN_MACOSX.0,
            (10, 13, 0),
            None,
        ),
        (
            "x86_64-apple-macosx10.14",
            macho::LC_BUILD_VERSION.0,
            (10, 14, 0),
            Some(macho::PLATFORM_MACOS),
        ),
        (
            "aarch64-apple-ios11.0",
            macho::LC_VERSION_MIN_IPHONEOS.0,
            (11, 0, 0),
            None,
        ),
        (
            "aarch64-apple-ios12.0",
            macho::LC_BUILD_VERSION.0,
            (12, 0, 0),
            Some(macho::PLATFORM_IOS),
        ),
    ] {
        let generated = record(triple).expect("Mach-O generation succeeds");
        let bytes = object_bytes(&generated);
        assert_eq!(
            version_command(&bytes),
            (command, version, platform),
            "target {triple}"
        );
    }
}

#[test]
fn macho_objects_use_target_version_commands() {
    check_macho_objects_use_target_version_commands();
}

fn check_legacy_version_rewrite_preserves_layout() {
    let function = record("x86_64-apple-darwin").expect("legacy Mach-O generation succeeds");
    let bytes = object_bytes(&function);
    let object = object::File::parse(bytes.as_slice()).expect("the rewritten object parses");
    let names = object
        .symbols()
        .map(|symbol| symbol.name().expect("a symbol name parses"))
        .collect::<Vec<_>>();
    assert!(names.contains(&"_caller"));
    assert!(names.contains(&"_callee"));

    let data = static_record("x86_64-apple-darwin").expect("legacy static generation succeeds");
    let bytes = object_bytes(&data);
    let object = object::File::parse(bytes.as_slice()).expect("the rewritten static object parses");
    let section = object
        .sections()
        .find(|section| section.name() == Ok("__const"))
        .expect("the static object has a const section");
    assert_eq!(
        section.data().expect("the const section data parses"),
        [1, 2, 3, 4]
    );
}

#[test]
fn legacy_version_rewrite_preserves_layout() {
    check_legacy_version_rewrite_preserves_layout();
}
