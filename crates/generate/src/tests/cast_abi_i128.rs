//! Exact `i128` cast ABI pieces for 16-byte aligned aggregates.

use cranelift_codegen::ir::types;
use cranelift_codegen::isa::CallConv;
use instance::abi::{
    AbiId, AbiRecord, AbiRecords, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind,
};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::layout::{Field, Fields, LayoutId, LayoutTable, Repr, Tail};
use instance::mir::{BlockId, Operand, Rvalue, Statement, StatementKind};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::{Object, ObjectSection};
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::cast_abi::{U64, cast_abi, single};
use super::{AARCH64_LINUX, LOC, block, cpu_for_triple, object_bytes, options, place};
use crate::abi::Passing;
use crate::{CodeRecord, generate};

const WIDE16: LayoutId = LayoutId(0);
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn wide16_layouts() -> LayoutTable {
    let aggregate = single(
        16,
        16,
        Repr::Memory(Tail::Sized),
        Fields::Offsets(vec![
            Field {
                offset: 0,
                layout: U64,
            },
            Field {
                offset: 8,
                layout: U64,
            },
        ]),
    );
    let mut layouts = super::cast_abi::cast_layouts();
    layouts.0[0] = aggregate;
    layouts
}

fn i128_cast() -> CastTarget {
    CastTarget {
        prefix: Vec::new(),
        rest_offset: None,
        rest: Reg {
            kind: RegKind::Integer,
            size: 16,
        },
        rest_size: 16,
        rest_consecutive: false,
    }
}

fn i128_mode() -> PassMode {
    PassMode::Cast {
        pad_i32: false,
        cast: i128_cast(),
    }
}

fn i128_arg() -> ArgAbi {
    ArgAbi {
        layout: WIDE16,
        mode: i128_mode(),
    }
}

fn direct_word() -> ArgAbi {
    ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    }
}

fn word_pair_mode() -> PassMode {
    PassMode::Cast {
        pad_i32: false,
        cast: CastTarget {
            prefix: Vec::new(),
            rest_offset: None,
            rest: Reg {
                kind: RegKind::Integer,
                size: 8,
            },
            rest_size: 16,
            rest_consecutive: false,
        },
    }
}

fn lower_i128(conv: CallConv, triple: &str) -> crate::lower::Lowered<crate::abi::CallSignature> {
    let mut abi = cast_abi(16);
    abi.args[0] = i128_arg();
    abi.ret = i128_arg();
    crate::abi::lower(
        &abi,
        &wide16_layouts(),
        conv,
        &triple.parse().expect("the AArch64 triple parses"),
    )
}

fn forwarding_code() -> Code {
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
        locals: vec![WIDE16, WIDE16, WIDE16],
        arg_count: 1,
        blocks: vec![call_block, return_block],
    }
}

fn forwarding_record(triple: &str) -> Result<CodeRecord, receipt::capability::Capability> {
    let mut abi = cast_abi(16);
    abi.args[0] = i128_arg();
    abi.ret = i128_arg();
    let body = Body {
        kind: BodyKind::Function(forwarding_code()),
        symbol: "i128castcaller".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: wide16_layouts(),
        constants: Vec::new(),
        allocations: Vec::new(),
        symbols: vec![Symbol {
            name: "i128castcallee".to_owned(),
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
    let raw = RawInstance {
        pin: Pin::new(Digest::of(b"crab generate i128 cast ABI test")),
        body,
        abis: AbiRecords(vec![abi.clone(), abi]),
    };
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the i128 cast ABI instance verifies");
    generate(body, abis, options())
}

fn pressure_abi() -> AbiRecord {
    let mut args = (0..5).map(|_| direct_word()).collect::<Vec<_>>();
    args.push(i128_arg());
    args.push(ArgAbi {
        layout: WIDE16,
        mode: word_pair_mode(),
    });
    AbiRecord {
        convention: Convention::Rust,
        args,
        ret: ArgAbi {
            layout: U64,
            mode: PassMode::Ignore,
        },
        variadic: false,
        fixed_count: 7,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

fn lower_pressure(conv: CallConv, triple: &str) -> crate::abi::CallSignature {
    crate::abi::lower(
        &pressure_abi(),
        &wide16_layouts(),
        conv,
        &triple.parse().expect("the AArch64 triple parses"),
    )
    .expect("the i128 cast pressure ABI lowers")
}

fn check_exact_i128_cast_signature_is_one_wide_integer() {
    for (triple, conv) in [
        (AARCH64_LINUX, CallConv::SystemV),
        (AARCH64_MACOS, CallConv::AppleAarch64),
        (AARCH64_WINDOWS, CallConv::WindowsFastcall),
    ] {
        let lowered = lower_i128(conv, triple).expect("the exact i128 cast ABI lowers");
        let params = lowered
            .signature
            .params
            .iter()
            .map(|param| param.value_type)
            .collect::<Vec<_>>();
        let returns = lowered
            .signature
            .returns
            .iter()
            .map(|param| param.value_type)
            .collect::<Vec<_>>();
        assert_eq!(params, [types::I128], "wrong argument shape for {triple}");
        assert_eq!(returns, [types::I128], "wrong return shape for {triple}");
    }
}

fn positions(bytes: &[u8], sequence: &[u8]) -> Vec<usize> {
    bytes
        .windows(sequence.len())
        .enumerate()
        .filter_map(|(index, window)| (window == sequence).then_some(index))
        .collect()
}

fn check_aarch64_pair_loads_bracket_call_and_return(text: &[u8], triple: &str) {
    let pair_loads = positions(text, &[0x00, 0x04, 0x40, 0xa9]);
    let call = positions(text, &[0x40, 0x00, 0x3f, 0xd6])
        .first()
        .copied()
        .unwrap_or_else(|| panic!("the callee is not reached through blr x2 for {triple}"));
    let ret = positions(text, &[0xc0, 0x03, 0x5f, 0xd6])
        .last()
        .copied()
        .unwrap_or_else(|| panic!("the function does not return for {triple}"));
    let before_call = pair_loads.iter().copied().filter(|index| *index < call);
    let after_call = pair_loads
        .iter()
        .copied()
        .filter(|index| *index > call && *index < ret);
    assert!(
        before_call.count() == 1 && after_call.count() == 1,
        "x0/x1 pair loads do not bracket the call and return for {triple}: {text:02x?}"
    );
}

fn check_exact_i128_cast_objects_cover_aarch64_targets() {
    for triple in [AARCH64_LINUX, AARCH64_MACOS, AARCH64_WINDOWS] {
        let record = forwarding_record(triple).expect("the exact i128 cast object lowers");
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the object parses");
        let section = object
            .sections()
            .find(|section| {
                section
                    .name()
                    .is_ok_and(|name| name == ".text" || name == "__text")
            })
            .unwrap_or_else(|| panic!("no text section for {triple}"));
        let text = section.data().expect("the text section has bytes");
        check_aarch64_pair_loads_bracket_call_and_return(text, triple);
    }
}

fn check_i128_cast_pressure_consumes_a_wide_integer_pair() {
    let cases = [
        (AARCH64_LINUX, CallConv::SystemV, 0),
        (AARCH64_MACOS, CallConv::AppleAarch64, 1),
        (AARCH64_WINDOWS, CallConv::WindowsFastcall, 0),
    ];
    for (triple, conv, padding) in cases {
        let lowered = lower_pressure(conv, triple);
        let Passing::Cast(plan) = lowered.args[6] else {
            panic!("the following aggregate is not a cast for {triple}")
        };
        assert_eq!(
            plan.register_padding(),
            padding,
            "wrong stack-pressure padding for {triple}"
        );
    }
}

fn check_inexact_i128_cast_shapes_are_refused() {
    for (cast, size, align) in [
        (
            CastTarget {
                rest_size: 32,
                ..i128_cast()
            },
            32,
            16,
        ),
        (
            CastTarget {
                rest_offset: Some(0),
                ..i128_cast()
            },
            16,
            16,
        ),
        (
            CastTarget {
                prefix: vec![Reg {
                    kind: RegKind::Integer,
                    size: 8,
                }],
                rest_size: 16,
                ..i128_cast()
            },
            32,
            16,
        ),
        (
            CastTarget {
                prefix: vec![Reg {
                    kind: RegKind::Integer,
                    size: 16,
                }],
                rest_size: 0,
                ..i128_cast()
            },
            16,
            16,
        ),
    ] {
        let mut layouts = wide16_layouts();
        layouts.0[0].size = size;
        layouts.0[0].align = align;
        let mut abi = cast_abi(16);
        abi.args[0].mode = PassMode::Cast {
            pad_i32: false,
            cast: cast.clone(),
        };
        abi.ret.mode = PassMode::Cast {
            pad_i32: false,
            cast,
        };
        assert!(
            crate::abi::lower(
                &abi,
                &layouts,
                CallConv::SystemV,
                &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
            )
            .is_err(),
            "an inexact i128 cast shape lowers"
        );
    }
}

#[test]
fn exact_i128_cast_signature_is_one_wide_integer() {
    check_exact_i128_cast_signature_is_one_wide_integer();
}

#[test]
fn exact_i128_cast_objects_cover_aarch64_targets() {
    check_exact_i128_cast_objects_cover_aarch64_targets();
}

#[test]
fn i128_cast_pressure_consumes_a_wide_integer_pair() {
    check_i128_cast_pressure_consumes_a_wide_integer_pair();
}

#[test]
fn inexact_i128_cast_shapes_are_refused() {
    check_inexact_i128_cast_shapes_are_refused();
}
