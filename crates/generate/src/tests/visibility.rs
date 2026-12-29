use instance::body::Visibility;
use instance::verify::verify;
use object::read::ObjectSymbol as _;
use object::{Architecture, BinaryFormat, Object, SymbolFlags, elf};

use super::{
    AARCH64_ANDROID, AARCH64_LINUX, X86_64_ANDROID, X86_64_LINUX, object_bytes, options, raw,
    static_raw,
};
use crate::{CodeRecord, SymbolLinkage, generate};

const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_IOS: &str = "x86_64-apple-ios";
const AARCH64_IOS: &str = "aarch64-apple-ios";
const AARCH64_IOS_SIM: &str = "aarch64-apple-ios-sim";

fn target_rows() -> [(&'static str, BinaryFormat, Architecture); 11] {
    [
        (X86_64_LINUX, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_LINUX, BinaryFormat::Elf, Architecture::Aarch64),
        (X86_64_ANDROID, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_ANDROID, BinaryFormat::Elf, Architecture::Aarch64),
        (X86_64_WINDOWS, BinaryFormat::Coff, Architecture::X86_64),
        (AARCH64_WINDOWS, BinaryFormat::Coff, Architecture::Aarch64),
        (X86_64_MACOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_MACOS, BinaryFormat::MachO, Architecture::Aarch64),
        (X86_64_IOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_IOS, BinaryFormat::MachO, Architecture::Aarch64),
        (AARCH64_IOS_SIM, BinaryFormat::MachO, Architecture::Aarch64),
    ]
}

fn protected_static_record(triple: &str) -> CodeRecord {
    let mut raw = static_raw(triple);
    raw.body.visibility = Visibility::Protected;
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the protected static instance verifies");
    generate(body, abis, options()).expect("protected static generation succeeds")
}

fn protected_function_record(triple: &str) -> CodeRecord {
    let mut raw = raw(triple, true);
    raw.body.visibility = Visibility::Protected;
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the protected function instance verifies");
    generate(body, abis, options()).expect("protected function generation succeeds")
}

fn object_name(format: BinaryFormat, name: &str) -> String {
    if format == BinaryFormat::MachO {
        format!("_{name}")
    } else {
        name.to_owned()
    }
}

fn expected_record_linkage(format: BinaryFormat) -> SymbolLinkage {
    if format == BinaryFormat::Elf {
        SymbolLinkage::Protected
    } else {
        SymbolLinkage::Export
    }
}

fn check_object_visibility(
    object: &object::File<'_>,
    format: BinaryFormat,
    architecture: Architecture,
    name: &str,
    kind: object::SymbolKind,
) {
    assert_eq!(object.format(), format);
    assert_eq!(object.architecture(), architecture);
    let object_name = object_name(format, name);
    let symbol = object
        .symbols()
        .find(|symbol| symbol.name() == Ok(object_name.as_str()))
        .expect("the protected object symbol exists");
    assert_eq!(symbol.kind(), kind);
    assert!(!symbol.is_undefined());
    if format != BinaryFormat::Elf {
        return;
    }
    let SymbolFlags::Elf { st_other, .. } = symbol.flags() else {
        panic!("the ELF protected symbol carries ELF flags");
    };
    assert_eq!(st_other.0, elf::STV_PROTECTED.0);
}

fn check_protected_record(
    record: &CodeRecord,
    format: BinaryFormat,
    architecture: Architecture,
    triple: &str,
    name: &str,
    kind: object::SymbolKind,
) {
    let symbol = record
        .symbols()
        .iter()
        .find(|symbol| symbol.name == name)
        .expect("the protected record symbol exists");
    assert_eq!(symbol.linkage, expected_record_linkage(format), "{triple}");
    let bytes = object_bytes(record);
    let object = object::File::parse(bytes.as_slice()).expect("the protected object parses");
    check_object_visibility(&object, format, architecture, name, kind);
}

fn check_protected_objects_match_target_oracles() {
    for (triple, format, architecture) in target_rows() {
        check_protected_record(
            &protected_static_record(triple),
            format,
            architecture,
            triple,
            "static",
            object::SymbolKind::Data,
        );
        check_protected_record(
            &protected_function_record(triple),
            format,
            architecture,
            triple,
            "caller",
            object::SymbolKind::Text,
        );
    }
}

#[test]
fn protected_objects_match_target_oracles() {
    check_protected_objects_match_target_oracles();
}
