use cranelift_codegen::ir::{Type, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{
    AbiId, AbiRecord, AbiRecords, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind,
};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::layout::{Field, Fields, LayoutId, LayoutTable, Repr, Scalar, Tail};
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::Object;
use object::read::ObjectSection;
use object::{BinaryFormat, SectionKind};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::cast_abi::single;
use super::{LOC, block, cpu_for_triple, object_bytes, options, place};

const HFA2: LayoutId = LayoutId(0);
const F64_LAYOUT: LayoutId = LayoutId(1);
const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";

fn hfa_layouts() -> LayoutTable {
    let float = single(
        8,
        8,
        Repr::Scalar(Scalar::Float { bits: 64 }),
        Fields::Primitive,
    );
    let aggregate = single(
        16,
        8,
        Repr::Memory(Tail::Sized),
        Fields::Offsets(vec![
            Field {
                offset: 0,
                layout: F64_LAYOUT,
            },
            Field {
                offset: 8,
                layout: F64_LAYOUT,
            },
        ]),
    );
    LayoutTable(vec![aggregate, float])
}

fn hfa_cast(rest_size: u64) -> CastTarget {
    CastTarget {
        prefix: Vec::new(),
        rest_offset: None,
        rest: Reg {
            kind: RegKind::Float,
            size: 8,
        },
        rest_size,
        rest_consecutive: true,
    }
}

fn hfa_mode(rest_size: u64) -> PassMode {
    PassMode::Cast {
        pad_i32: false,
        cast: hfa_cast(rest_size),
    }
}

fn hfa_abi(mode: PassMode) -> AbiRecord {
    let arg = ArgAbi {
        layout: HFA2,
        mode: mode.clone(),
    };
    AbiRecord {
        convention: Convention::Rust,
        args: vec![arg.clone()],
        ret: arg,
        variadic: false,
        fixed_count: 1,
        can_unwind: false,
    }
}

fn lower_hfa(
    triple: &str,
    conv: CallConv,
    mode: PassMode,
) -> Result<crate::abi::CallSignature, receipt::capability::Capability> {
    crate::abi::lower(
        &hfa_abi(mode),
        &hfa_layouts(),
        conv,
        &triple.parse().expect("the target triple parses"),
    )
}

fn shape(lowered: &crate::abi::CallSignature) -> (Vec<Type>, Vec<Type>) {
    let params = lowered
        .signature
        .params
        .iter()
        .map(|param| param.value_type)
        .collect();
    let returns = lowered
        .signature
        .returns
        .iter()
        .map(|param| param.value_type)
        .collect();
    (params, returns)
}

pub(super) fn check_aarch64_consecutive_float_cast_signature() {
    for (triple, conv) in [
        (AARCH64_LINUX, CallConv::SystemV),
        (AARCH64_MACOS, CallConv::AppleAarch64),
        (AARCH64_WINDOWS, CallConv::WindowsFastcall),
    ] {
        let lowered = lower_hfa(triple, conv, hfa_mode(16))
            .expect("an AArch64 homogeneous float pair lowers");
        assert_eq!(
            shape(&lowered),
            (vec![types::F64, types::F64], vec![types::F64, types::F64]),
            "wrong homogeneous float pair shape for {triple}"
        );
    }
}

pub(super) fn check_consecutive_float_cast_is_target_bounded() {
    assert!(
        lower_hfa(X86_64_LINUX, CallConv::SystemV, hfa_mode(16)).is_err(),
        "a consecutive homogeneous float pair lowers outside AArch64"
    );
}

pub(super) fn check_consecutive_cast_boundaries_are_typed_refusals() {
    let mut prefixed = hfa_cast(16);
    prefixed.prefix.push(Reg {
        kind: RegKind::Float,
        size: 8,
    });
    let mut integer = hfa_cast(16);
    integer.rest.kind = RegKind::Integer;
    let mut shifted = hfa_cast(8);
    shifted.rest_offset = Some(8);
    for mut cast in [prefixed, integer, shifted, hfa_cast(12), hfa_cast(40)] {
        cast.rest_consecutive = true;
        assert!(
            lower_hfa(
                AARCH64_LINUX,
                CallConv::SystemV,
                PassMode::Cast {
                    pad_i32: false,
                    cast,
                },
            )
            .is_err(),
            "an out-of-lane consecutive cast lowers"
        );
    }
}

fn direct_float_arg() -> ArgAbi {
    ArgAbi {
        layout: F64_LAYOUT,
        mode: PassMode::Direct(Extension::None),
    }
}

pub(super) fn check_partial_float_pressure_is_a_typed_refusal() {
    let scalar = direct_float_arg();
    let mut args = (0..7).map(|_| scalar.clone()).collect::<Vec<_>>();
    args.push(ArgAbi {
        layout: HFA2,
        mode: hfa_mode(16),
    });
    args.push(scalar.clone());
    let abi = AbiRecord {
        convention: Convention::Rust,
        args,
        ret: scalar,
        variadic: false,
        fixed_count: 9,
        can_unwind: false,
    };
    let result = crate::abi::lower(
        &abi,
        &hfa_layouts(),
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    );
    assert!(
        result.is_err(),
        "a homogeneous float pair splits across partial float pressure"
    );
}

fn caller_code() -> Code {
    let call_block = block(TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(1),
        },
        args: vec![Operand::Copy(place(1))],
        destination: place(2),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    let mut return_block = block(TerminatorKind::Return);
    return_block.statements.push(Statement {
        loc: LOC,
        kind: StatementKind::Assign {
            place: place(0),
            value: Rvalue::Use(Operand::Copy(place(2))),
        },
    });
    Code {
        abi: AbiId(0),
        locals: vec![HFA2, HFA2, HFA2],
        arg_count: 1,
        blocks: vec![call_block, return_block],
    }
}

fn hfa_raw(triple: &str) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(caller_code()),
        symbol: "hfaforward".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: hfa_layouts(),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec![Symbol {
            name: "hfacallee".to_owned(),
            kind: SymbolKind::Function,
            weak: false,
        }],
        comp_dir: String::new(),
        files: vec!["src/lib.rs".to_owned()],
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate hfa cast test")),
        body,
        abis: AbiRecords(vec![hfa_abi(hfa_mode(16)), hfa_abi(hfa_mode(16))]),
    }
}

fn hfa_record(triple: &str) -> Result<crate::CodeRecord, receipt::capability::Capability> {
    let raw = hfa_raw(triple);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the homogeneous float instance verifies");
    crate::generate(body, abis, options())
}

fn text_bytes(bytes: &[u8]) -> Vec<u8> {
    object::File::parse(bytes)
        .expect("the object parses")
        .sections()
        .find(|section| section.kind() == SectionKind::Text)
        .and_then(|section| section.data().ok().map(<[u8]>::to_vec))
        .expect("the object has a text section")
}

fn floating_memory(word: u32, opcode: u32, register: u32) -> bool {
    word & 0xffe0_0000 == opcode && word & 0x1f == register
}

fn floating_event(word: u32) -> Option<u8> {
    let events = [
        (0xfc00_0000, 0, 0),
        (0xfd00_0000, 0, 0),
        (0xfc00_0000, 1, 1),
        (0xfd00_0000, 1, 1),
        (0xfc40_0000, 0, 2),
        (0xfd40_0000, 0, 2),
        (0xfc40_0000, 1, 3),
        (0xfd40_0000, 1, 3),
    ];
    events.iter().find_map(|(opcode, register, event)| {
        floating_memory(word, *opcode, *register).then_some(*event)
    })
}

fn aarch64_float_pair_dataflow_is_ordered(text: &[u8]) -> bool {
    let mut stage = 0u8;
    for word in text
        .chunks_exact(4)
        .map(|chunk| u32::from_le_bytes([chunk[0], chunk[1], chunk[2], chunk[3]]))
    {
        if word == 0xd63f_0000 {
            if stage != 4 {
                return false;
            }
            stage = 5;
            continue;
        }
        if word == 0xd65f_03c0 {
            return stage == 9;
        }
        let Some(event) = floating_event(word) else {
            continue;
        };
        let expected = match stage {
            0 => 0,
            1 => 1,
            2 => 2,
            3 => 3,
            5 => 0,
            6 => 1,
            7 => 2,
            8 => 3,
            _ => return false,
        };
        if event != expected {
            return false;
        }
        stage += 1;
    }
    false
}

pub(super) fn check_aarch64_consecutive_float_objects_cover_the_matrix() {
    for (triple, format) in [
        (AARCH64_LINUX, BinaryFormat::Elf),
        (AARCH64_MACOS, BinaryFormat::MachO),
        (AARCH64_WINDOWS, BinaryFormat::Coff),
    ] {
        let record = hfa_record(triple).expect("homogeneous float generation succeeds");
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the object parses");
        assert_eq!(object.format(), format, "wrong object format for {triple}");
        assert!(
            aarch64_float_pair_dataflow_is_ordered(&text_bytes(&bytes)),
            "the homogeneous float pair is not forwarded and returned through d0/d1 in order"
        );
    }
}

#[test]
fn aarch64_consecutive_float_cast_signature() {
    check_aarch64_consecutive_float_cast_signature();
}

#[test]
fn consecutive_float_cast_is_target_bounded() {
    check_consecutive_float_cast_is_target_bounded();
}

#[test]
fn consecutive_cast_boundaries_are_typed_refusals() {
    check_consecutive_cast_boundaries_are_typed_refusals();
}

#[test]
fn partial_float_pressure_is_a_typed_refusal() {
    check_partial_float_pressure_is_a_typed_refusal();
}

#[test]
fn aarch64_consecutive_float_objects_cover_the_matrix() {
    check_aarch64_consecutive_float_objects_cover_the_matrix();
}
