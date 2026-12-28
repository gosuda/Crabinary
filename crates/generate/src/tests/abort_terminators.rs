use instance::body::{BodyKind, SymbolId};
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _, RelocationTarget, SymbolIndex};
use object::{Architecture, BinaryFormat, Object};
use receipt::capability::Capability;

use super::{block, object_bytes, options, raw};
use crate::{CodeRecord, generate};

const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn abort_raw(triple: &str) -> RawInstance {
    let mut input = raw(triple, true);
    let BodyKind::Function(code) = &mut input.body.kind else {
        panic!("the test fixture is a function body");
    };
    code.blocks = vec![block(TerminatorKind::Abort(SymbolId(0)))];
    input.body.symbols[0].name = "abortee".to_owned();
    input
}

fn abort_record(triple: &str) -> Result<CodeRecord, Capability> {
    let input = abort_raw(triple);
    let pin = input.pin;
    let (body, abis) = verify(input, &pin).expect("the abort instance verifies");
    generate(body, abis, options())
}

fn abortee_name(name: &str) -> bool {
    name.strip_prefix('_').unwrap_or(name) == "abortee"
}

fn text_has_no_fallthrough(bytes: &[u8], architecture: Architecture) -> bool {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let text = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Text)
        .expect("the object has a text section");
    let data = text.data().expect("the text section has data");
    match architecture {
        Architecture::X86_64 => data.ends_with(&[0x0f, 0x0b]),
        Architecture::Aarch64 => data.ends_with(&[0x1f, 0xc1, 0x00, 0x00]),
        _ => false,
    }
}

fn relocation_symbol_is_abortee(object: &object::File<'_>, index: SymbolIndex) -> bool {
    object
        .symbol_by_index(index)
        .ok()
        .and_then(|symbol| symbol.name().ok())
        .is_some_and(abortee_name)
}

fn refptr_targets_abortee(object: &object::File<'_>, index: SymbolIndex) -> bool {
    let Ok(symbol) = object.symbol_by_index(index) else {
        return false;
    };
    let Ok(name) = symbol.name() else {
        return false;
    };
    if symbol.is_undefined() || !name.strip_prefix(".refptr.").is_some_and(abortee_name) {
        return false;
    }
    let Some(section_index) = symbol.section_index() else {
        return false;
    };
    let Ok(section) = object.section_by_index(section_index) else {
        return false;
    };
    section.relocations().any(|(offset, relocation)| {
        if offset != 0 {
            return false;
        }
        let RelocationTarget::Symbol(target) = relocation.target() else {
            return false;
        };
        relocation_symbol_is_abortee(object, target)
    })
}

fn text_relocation_reaches_abortee(bytes: &[u8]) -> bool {
    let object = object::File::parse(bytes).expect("the emitted bytes parse as an object");
    let text = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Text)
        .expect("the object has a text section");
    text.relocations().any(|(_, relocation)| {
        let RelocationTarget::Symbol(index) = relocation.target() else {
            return false;
        };
        relocation_symbol_is_abortee(&object, index) || refptr_targets_abortee(&object, index)
    })
}

fn check_weak_abort_symbols_are_typed_refusals() {
    let mut input = abort_raw(X86_64_LINUX);
    input.body.symbols[0].weak = true;
    let pin = input.pin;
    let (body, abis) = verify(input, &pin).expect("the weak abort instance verifies");
    let capability = generate(body, abis, options()).expect_err("a weak abort target is refused");
    assert_eq!(capability.owner(), receipt::capability::Owner::Generate);
    assert_eq!(capability.name(), "unknown");
}

fn check_abort_terminators_emit_targeted_calls_across_object_formats() {
    for (triple, format, architecture) in [
        (X86_64_LINUX, BinaryFormat::Elf, Architecture::X86_64),
        (AARCH64_LINUX, BinaryFormat::Elf, Architecture::Aarch64),
        (X86_64_MACOS, BinaryFormat::MachO, Architecture::X86_64),
        (AARCH64_MACOS, BinaryFormat::MachO, Architecture::Aarch64),
        (X86_64_WINDOWS, BinaryFormat::Coff, Architecture::X86_64),
        (AARCH64_WINDOWS, BinaryFormat::Coff, Architecture::Aarch64),
    ] {
        let record = abort_record(triple).expect("abort generation succeeds");
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the object parses");
        assert_eq!(
            (object.format(), object.architecture()),
            (format, architecture)
        );
        assert!(text_relocation_reaches_abortee(&bytes));
        assert!(text_has_no_fallthrough(&bytes, architecture));
    }
}

#[test]
fn abort_terminators_emit_targeted_calls_across_object_formats() {
    check_abort_terminators_emit_targeted_calls_across_object_formats();
}

#[test]
fn weak_abort_symbols_are_typed_refusals() {
    check_weak_abort_symbols_are_typed_refusals();
}
