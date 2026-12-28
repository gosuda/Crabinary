use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::layout::LayoutTable;
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::Object;
use object::read::ObjectSection;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::{LOC, U32, block, layout, object_bytes, options, place};
use crate::{CodeRecord, generate};

const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const RCX: u8 = 1;
const RDI: u8 = 7;

fn identity_abi(convention: Convention) -> AbiRecord {
    let direct = ArgAbi {
        layout: U32,
        mode: PassMode::Direct(Extension::None),
    };
    AbiRecord {
        convention,
        args: vec![direct.clone()],
        ret: direct,
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn identity_code() -> Code {
    let mut source = block(instance::terminator::TerminatorKind::Return);
    source.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Copy(place(1))),
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![U32, U32],
        arg_count: 1,
        blocks: vec![source],
    }
}

fn identity_raw(triple: &str, convention: Convention) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(identity_code()),
        symbol: "identity".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: LayoutTable(vec![layout()]),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: Vec::new(),
        comp_dir: ".".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: "x86-64".to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate calling convention test")),
        body,
        abis: AbiRecords(vec![identity_abi(convention)]),
    }
}

fn constant_call_code() -> Code {
    Code {
        abi: AbiId(0),
        locals: vec![U32],
        arg_count: 0,
        blocks: vec![
            block(TerminatorKind::Call {
                callee: Callee::Direct {
                    symbol: SymbolId(0),
                    abi: AbiId(1),
                },
                args: vec![Operand::Constant(ConstId(0))],
                destination: place(0),
                target: Some(BlockId(1)),
                unwind: UnwindAction::Unreachable,
            }),
            block(TerminatorKind::Return),
        ],
    }
}

fn constant_call_abis(convention: Convention) -> AbiRecords {
    let ret = ArgAbi {
        layout: U32,
        mode: PassMode::Direct(Extension::None),
    };
    let outer = AbiRecord {
        convention,
        args: Vec::new(),
        ret: ret.clone(),
        variadic: false,
        fixed_count: 0,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let imported = AbiRecord {
        convention,
        args: vec![ret.clone()],
        ret,
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    AbiRecords(vec![outer, imported])
}

fn constant_call_raw(triple: &str, convention: Convention) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(constant_call_code()),
        symbol: "caller".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: LayoutTable(vec![layout()]),
        constants: vec![Constant {
            layout: U32,
            value: ConstValue::Scalar(ConstScalar::Int(7)),
        }],
        allocations: Vec::new(),
        symbols: vec![Symbol {
            name: "callee".to_owned(),
            kind: SymbolKind::Function,
            weak: false,
        }],
        comp_dir: ".".to_owned(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: "x86-64".to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate calling convention call test")),
        body,
        abis: constant_call_abis(convention),
    }
}

fn constant_call_record(
    triple: &str,
    convention: Convention,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = constant_call_raw(triple, convention);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the constant-call instance verifies");
    generate(body, abis, options())
}

fn identity_record(
    triple: &str,
    convention: Convention,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = identity_raw(triple, convention);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the identity instance verifies");
    generate(body, abis, options())
}

fn text_bytes(object_bytes: &[u8]) -> Vec<u8> {
    let object = object::File::parse(object_bytes).expect("the identity object parses");
    let section = object
        .sections()
        .find(|section| section.name() == Ok(".text"))
        .expect("the identity object has one text section");
    section.data().expect("the text section has bytes").to_vec()
}

fn moves_eax_from(bytes: &[u8], register: u8) -> bool {
    let reg_to_rm = 0xc0 + (register << 3);
    let rm_to_reg = 0xc0 + register;
    bytes
        .windows(2)
        .any(|pair| pair == [0x89, reg_to_rm] || pair == [0x8b, rm_to_reg])
}

fn assert_identity_reads_first_argument_from(register: u8, convention: Convention) {
    let record = identity_record(X86_64_WINDOWS, convention)
        .expect("Windows x64 identity generation succeeds");
    let bytes = object_bytes(&record);
    let text = text_bytes(&bytes);
    assert!(
        moves_eax_from(&text, register),
        "identity does not move the first argument register into eax: {text:02x?}"
    );
}

fn check_windows_x64_c_identity_reads_the_first_integer_argument_from_rcx() {
    assert_identity_reads_first_argument_from(RCX, Convention::C);
}

fn check_windows_x64_win64_identity_reads_the_first_integer_argument_from_rcx() {
    assert_identity_reads_first_argument_from(RCX, Convention::Win64);
}

fn check_windows_x64_sysv64_identity_reads_the_first_integer_argument_from_rdi() {
    assert_identity_reads_first_argument_from(RDI, Convention::SysV64);
}

#[test]
fn windows_x64_c_identity_reads_the_first_integer_argument_from_rcx() {
    check_windows_x64_c_identity_reads_the_first_integer_argument_from_rcx();
}

#[test]
fn windows_x64_win64_identity_reads_the_first_integer_argument_from_rcx() {
    check_windows_x64_win64_identity_reads_the_first_integer_argument_from_rcx();
}

#[test]
fn windows_x64_sysv64_identity_reads_the_first_integer_argument_from_rdi() {
    check_windows_x64_sysv64_identity_reads_the_first_integer_argument_from_rdi();
}

fn loads_seven_into(bytes: &[u8], opcode: u8) -> bool {
    bytes.windows(5).any(|part| part == [opcode, 7, 0, 0, 0])
}

fn check_windows_x64_c_call_places_the_first_constant_argument_in_ecx() {
    let record = constant_call_record(X86_64_WINDOWS, Convention::C)
        .expect("Windows x64 constant-call generation succeeds");
    let bytes = object_bytes(&record);
    let text = text_bytes(&bytes);
    assert!(
        loads_seven_into(&text, 0xb9),
        "constant call does not load seven into ecx: {text:02x?}"
    );
}

#[test]
fn windows_x64_c_call_places_the_first_constant_argument_in_ecx() {
    check_windows_x64_c_call_places_the_first_constant_argument_in_ecx();
}
