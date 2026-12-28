mod aarch64;
mod aarch64_macho;
mod cross_target;
mod initializer;
mod macho_evidence;
mod merge;
mod rows;
mod x86_coff;
mod x86_macho;
mod zero;

use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{BodyKind, Symbol, SymbolId, SymbolKind};
use instance::constant::{
    AllocId, ConstId, ConstScalar, ConstValue, Constant, RelocTarget, Relocation,
};
use instance::layout::{Fields, LayoutId, LayoutTable, Repr, Scalar};
use instance::mir::{Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::TerminatorKind;
use instance::verify::verify;
use object::read::{ObjectSection, ObjectSymbol as _, RelocationFlags, RelocationTarget};
use object::{Object, elf};
use receipt::capability::Capability;

use super::cast_abi::single;
use super::i128_abi::{second_raw, text_bytes};
use super::{AARCH64_LINUX, LOC, X86_64_LINUX, block, object_bytes, options, place, static_raw};
use crate::CodeRecord;

const U64: LayoutId = LayoutId(0);
const PTR: LayoutId = LayoutId(1);
const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const TLS_SEQUENCE: [u8; 16] = [
    0x66, 0x48, 0x8d, 0x3d, 0, 0, 0, 0, 0x66, 0x66, 0x48, 0xe8, 0, 0, 0, 0,
];

fn layouts() -> LayoutTable {
    let integer = single(
        8,
        8,
        Repr::Scalar(Scalar::Int {
            bits: 64,
            signed: false,
        }),
        Fields::Primitive,
    );
    let mut pointer = single(8, 8, Repr::Scalar(Scalar::Pointer), Fields::Primitive);
    pointer.pointee = Some(U64);
    LayoutTable(vec![integer, pointer])
}

fn abi() -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        args: Vec::new(),
        ret: ArgAbi {
            layout: PTR,
            mode: PassMode::Direct(Extension::None),
        },
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn tls_code(constant_address: bool) -> instance::body::Code {
    let value = if constant_address {
        Rvalue::Use(Operand::Constant(ConstId(0)))
    } else {
        Rvalue::ThreadLocalAddress(SymbolId(0))
    };
    let mut source = block(TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value,
        },
    });
    instance::body::Code {
        abi: AbiId(0),
        locals: vec![PTR],
        arg_count: 0,
        blocks: vec![source],
    }
}

fn tls_function_raw(triple: &str, kind: SymbolKind, constant_address: bool) -> RawInstance {
    let mut raw = second_raw(triple);
    raw.body.symbol = "tls_address".to_owned();
    raw.body.kind = BodyKind::Function(tls_code(constant_address));
    raw.body.layouts = layouts();
    raw.body.constants = constant_address
        .then_some(Constant {
            layout: PTR,
            value: ConstValue::Scalar(ConstScalar::Pointer {
                target: RelocTarget::Symbol(SymbolId(0)),
                addend: 3,
            }),
        })
        .into_iter()
        .collect();
    raw.body.symbols = vec![Symbol {
        name: "tls_variable".to_owned(),
        kind,
        weak: false,
    }];
    raw.abis = AbiRecords(vec![abi()]);
    raw
}

fn generate_raw(raw: RawInstance) -> Result<CodeRecord, Capability> {
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the TLS instance verifies");
    crate::generate(body, abis, options())
}

fn tls_function_record(
    triple: &str,
    kind: SymbolKind,
    constant_address: bool,
) -> Result<CodeRecord, Capability> {
    generate_raw(tls_function_raw(triple, kind, constant_address))
}

fn tls_static_raw(triple: &str) -> RawInstance {
    let mut raw = static_raw(triple);
    let BodyKind::Static(mut data) = raw.body.kind else {
        panic!("the static test body is a static")
    };
    data.thread_local = true;
    raw.body.kind = BodyKind::Static(data);
    raw
}

fn tls_static_record(triple: &str) -> Result<CodeRecord, Capability> {
    generate_raw(tls_static_raw(triple))
}

fn relocation_names(record: &CodeRecord) -> Vec<(String, i64)> {
    record
        .relocations()
        .iter()
        .map(|relocation| {
            (
                record.symbols()[relocation.symbol].name.clone(),
                relocation.addend,
            )
        })
        .collect()
}

fn object_relocations(bytes: &[u8]) -> Vec<(String, RelocationFlags, i64, u64)> {
    let object = object::File::parse(bytes).expect("the emitted object parses");
    let text = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Text)
        .expect("the object has a text section");
    text.relocations()
        .map(|(offset, relocation)| {
            let RelocationTarget::Symbol(index) = relocation.target() else {
                panic!("a TLS relocation targets a symbol")
            };
            let symbol = object
                .symbol_by_index(index)
                .expect("the relocation target symbol parses");
            (
                symbol
                    .name()
                    .expect("the target symbol has a name")
                    .to_owned(),
                relocation.flags(),
                relocation.addend(),
                offset,
            )
        })
        .collect()
}

fn check_x86_tls_address_matches_general_dynamic_oracle() {
    let record = tls_function_record(X86_64_LINUX, SymbolKind::ThreadLocal, false)
        .expect("x86-64 ELF TLS address generation succeeds");
    let text = &record.sections()[0].bytes;
    assert!(
        text.windows(TLS_SEQUENCE.len())
            .any(|window| window == TLS_SEQUENCE),
        "x86-64 ELF TLS address is not the general-dynamic oracle: {text:02x?}"
    );
    let names = relocation_names(&record);
    assert_eq!(names.len(), 2);
    assert!(names.contains(&("tls_variable".to_owned(), -4)));
    assert!(names.contains(&("__tls_get_addr".to_owned(), -4)));

    let bytes = object_bytes(&record);
    let relocations = object_relocations(&bytes);
    let object_text = text_bytes(&bytes);
    let sequence = object_text
        .windows(TLS_SEQUENCE.len())
        .position(|window| window == TLS_SEQUENCE)
        .expect("the object text has the TLS sequence") as u64;
    assert!(
        relocations.iter().any(|(name, flags, addend, offset)| {
            name == "tls_variable"
                && *flags
                    == (RelocationFlags::Elf {
                        r_type: elf::R_X86_64_TLSGD,
                    })
                && *addend == -4
                && *offset == sequence + 4
        }),
        "the TLS variable relocation is not R_X86_64_TLSGD: {relocations:?}"
    );
    assert!(
        relocations.iter().any(|(name, flags, addend, offset)| {
            name == "__tls_get_addr"
                && *flags
                    == (RelocationFlags::Elf {
                        r_type: elf::R_X86_64_PLT32,
                    })
                && *addend == -4
                && *offset == sequence + 12
        }),
        "the TLS libcall relocation is not R_X86_64_PLT32: {relocations:?}"
    );
}

#[test]
fn x86_tls_address_matches_general_dynamic_oracle() {
    check_x86_tls_address_matches_general_dynamic_oracle();
}

fn x86_has_add_three(text: &[u8]) -> bool {
    text.windows(6)
        .any(|window| window[0] == 0x48 && window[1] == 0x05 && window[2..6] == [3, 0, 0, 0])
        || text.windows(4).any(|window| {
            (0x48..=0x4f).contains(&window[0])
                && window[1] == 0x83
                && (window[2] & 0xf8) == 0xc0
                && window[3] == 3
        })
        || text.windows(7).any(|window| {
            (0x48..=0x4f).contains(&window[0])
                && window[1] == 0x81
                && (window[2] & 0xf8) == 0xc0
                && window[3..7] == [3, 0, 0, 0]
        })
}

fn check_x86_tls_pointer_constant_adds_after_tls_address() {
    let record = tls_function_record(X86_64_LINUX, SymbolKind::ThreadLocal, true)
        .expect("x86-64 ELF TLS pointer constant generation succeeds");
    let text = &record.sections()[0].bytes;
    assert!(
        text.windows(TLS_SEQUENCE.len())
            .any(|window| window == TLS_SEQUENCE),
        "the constant TLS address is not the general-dynamic oracle: {text:02x?}"
    );
    assert!(
        x86_has_add_three(text),
        "the TLS constant addend is not added after the TLS address: {text:02x?}"
    );
}

#[test]
fn x86_tls_pointer_constant_adds_after_tls_address() {
    check_x86_tls_pointer_constant_adds_after_tls_address();
}

fn check_x86_tls_static_uses_tls_section_and_symbol() {
    let record =
        tls_static_record(X86_64_LINUX).expect("x86-64 ELF TLS static generation succeeds");
    assert_eq!(record.sections()[0].name, ".tdata");
    assert_eq!(record.sections()[0].bytes, [1, 2, 3, 4]);
    assert_eq!(record.symbols()[0].name, "static");

    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the TLS static object parses");
    let section = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Tls)
        .expect("the object has a TLS section");
    assert_eq!(section.name(), Ok(".tdata"));
    assert_eq!(
        section.data().expect("the TLS section has data"),
        [1, 2, 3, 4]
    );
    let symbol = object
        .symbols()
        .find(|symbol| symbol.name() == Ok("static"))
        .expect("the TLS static symbol exists");
    assert_eq!(symbol.kind(), object::SymbolKind::Tls);
    assert!(!symbol.is_undefined());
}

#[test]
fn x86_tls_static_uses_tls_section_and_symbol() {
    check_x86_tls_static_uses_tls_section_and_symbol();
}

fn expect_tls_refusal(result: Result<CodeRecord, Capability>, context: &str) {
    assert_eq!(
        result.expect_err(&format!("{context} is refused")).name(),
        "tls",
        "{context} capability"
    );
}

fn check_tls_target_and_shape_boundaries_are_typed_refusals() {
    expect_tls_refusal(
        tls_function_record(AARCH64_WINDOWS, SymbolKind::ThreadLocal, false),
        "AArch64 Windows TLS address",
    );
    expect_tls_refusal(
        tls_static_record(AARCH64_WINDOWS),
        "AArch64 Windows TLS static",
    );
    expect_tls_refusal(
        tls_function_record(X86_64_LINUX, SymbolKind::Data, false),
        "a non-TLS symbol in a TLS address",
    );

    let mut custom = tls_static_raw(X86_64_LINUX);
    custom.body.section = Some(".custom".to_owned());
    expect_tls_refusal(generate_raw(custom), "a custom-section TLS static");

    let mut relocated = tls_static_raw(X86_64_LINUX);
    relocated.body.allocations[0].bytes.resize(8, 0);
    relocated.body.allocations[0].relocations = vec![Relocation {
        offset: 0,
        target: RelocTarget::Symbol(SymbolId(0)),
        addend: 0,
    }];
    relocated.body.symbols = vec![Symbol {
        name: "other_tls".to_owned(),
        kind: SymbolKind::ThreadLocal,
        weak: false,
    }];
    expect_tls_refusal(
        generate_raw(relocated),
        "a TLS relocation in constant memory",
    );

    let mut allocated = tls_static_raw(X86_64_LINUX);
    allocated.body.allocations[0].bytes.resize(8, 0);
    allocated.body.allocations[0].relocations = vec![Relocation {
        offset: 0,
        target: RelocTarget::Alloc(AllocId(0)),
        addend: 0,
    }];
    expect_tls_refusal(
        generate_raw(allocated),
        "a TLS static initializer relocation to TLS allocation storage",
    );

    let mut nested = tls_static_raw(X86_64_LINUX);
    nested.body.allocations[0].bytes.resize(8, 0);
    nested.body.allocations[0].relocations = vec![Relocation {
        offset: 0,
        target: RelocTarget::Alloc(AllocId(1)),
        addend: 0,
    }];
    nested
        .body
        .allocations
        .push(instance::constant::Allocation {
            bytes: vec![0; 8],
            align: 8,
            mutable: false,
            relocations: vec![Relocation {
                offset: 0,
                target: RelocTarget::Alloc(AllocId(0)),
                addend: 0,
            }],
        });
    expect_tls_refusal(
        generate_raw(nested),
        "a nested allocation relocation to TLS allocation storage",
    );
}

#[test]
fn tls_target_and_shape_boundaries_are_typed_refusals() {
    check_tls_target_and_shape_boundaries_are_typed_refusals();
}
