use cranelift_codegen::ir::types;
use cranelift_codegen::isa::CallConv;
use instance::abi::{
    AbiId, AbiRecord, AbiRecords, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind,
};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::mir::{
    BinaryOp, BlockId, LocalId, Operand, Place, Projection, ProjectionKind, Rvalue,
};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::Object;
use object::read::ObjectSection;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::cast_abi::{U64, cast_arg, cast_layouts};
use super::indirect_memory_arguments::assign;
use super::{AARCH64_LINUX, block, cpu_for_triple, object_bytes, options, place};
use crate::abi::Passing;
use crate::{CodeRecord, generate};
const TWO_WORDS: instance::layout::LayoutId = instance::layout::LayoutId(0);
const CALLER_SCALARS: usize = 7;
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";

fn scalar_arg() -> ArgAbi {
    ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    }
}

fn caller_abi() -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        args: vec![cast_arg(16)],
        ret: scalar_arg(),
        variadic: false,
        fixed_count: 1,
        can_unwind: false,
    }
}

fn callee_abi(scalar_count: usize) -> AbiRecord {
    let scalar = scalar_arg();
    AbiRecord {
        convention: Convention::Rust,
        args: (0..scalar_count)
            .map(|_| scalar.clone())
            .chain([cast_arg(16), scalar.clone()])
            .collect(),
        ret: scalar_arg(),
        variadic: false,
        fixed_count: u32::try_from(scalar_count + 2).expect("the count fits u32"),
        can_unwind: false,
    }
}

fn pressure_caller_code(scalar_count: usize) -> Code {
    let constants = (0..scalar_count)
        .map(|index| {
            Operand::Constant(ConstId(
                u32::try_from(index).expect("the scalar index fits u32"),
            ))
        })
        .chain([
            Operand::Copy(place(1)),
            Operand::Constant(ConstId(
                u32::try_from(scalar_count).expect("the scalar count fits u32"),
            )),
        ])
        .collect();
    let call_block = block(TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(1),
        },
        args: constants,
        destination: place(2),
        target: Some(BlockId(1)),
        unwind: UnwindAction::Unreachable,
    });
    let mut return_block = block(TerminatorKind::Return);
    return_block
        .statements
        .push(assign(place(0), Rvalue::Use(Operand::Copy(place(2)))));
    Code {
        abi: AbiId(0),
        locals: vec![U64, TWO_WORDS, U64],
        arg_count: 1,
        blocks: vec![call_block, return_block],
    }
}

fn cast_field(local: u32, index: u32) -> Operand {
    Operand::Copy(Place {
        local: LocalId(local),
        projection: vec![Projection {
            kind: ProjectionKind::Field(index),
            layout: U64,
        }],
    })
}

fn pressure_callee_code(scalar_count: usize) -> Code {
    let aggregate = u32::try_from(scalar_count + 1).expect("the aggregate local fits u32");
    let trailing = u32::try_from(scalar_count + 2).expect("the trailing local fits u32");
    let mut return_block = block(TerminatorKind::Return);
    return_block.statements.extend([
        assign(
            place(0),
            Rvalue::Binary {
                op: BinaryOp::Add,
                left: cast_field(aggregate, 0),
                right: cast_field(aggregate, 1),
            },
        ),
        assign(
            place(0),
            Rvalue::Binary {
                op: BinaryOp::Add,
                left: Operand::Copy(place(0)),
                right: Operand::Copy(place(trailing)),
            },
        ),
    ]);
    let mut locals = vec![U64];
    locals.extend((0..scalar_count).map(|_| U64));
    locals.extend([TWO_WORDS, U64]);
    Code {
        abi: AbiId(1),
        locals,
        arg_count: u32::try_from(scalar_count + 2).expect("the argument count fits u32"),
        blocks: vec![return_block],
    }
}

fn pressure_constants(scalar_count: usize) -> Vec<Constant> {
    (1..=scalar_count as u128)
        .chain([10])
        .map(|value| Constant {
            layout: U64,
            value: ConstValue::Scalar(ConstScalar::Int(value)),
        })
        .collect()
}

fn pressure_raw(triple: &str, callee: bool, scalar_count: usize) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(if callee {
            pressure_callee_code(scalar_count)
        } else {
            pressure_caller_code(scalar_count)
        }),
        symbol: if callee {
            "pressurecallee".to_owned()
        } else {
            "pressurecaller".to_owned()
        },
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: cast_layouts(),
        constants: if callee {
            Vec::new()
        } else {
            pressure_constants(scalar_count)
        },
        allocations: Vec::new(),
        symbols: if callee {
            Vec::new()
        } else {
            vec![Symbol {
                name: "pressurecallee".to_owned(),
                kind: SymbolKind::Function,
                weak: false,
            }]
        },
        files: vec!["src/lib.rs".to_owned()],
        comp_dir: String::new(),
        target: TargetDescriptor {
            triple: triple.to_owned(),
            cpu: cpu_for_triple(triple).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate cast ABI pressure test")),
        body,
        abis: AbiRecords(vec![caller_abi(), callee_abi(scalar_count)]),
    }
}

fn pressure_record(
    triple: &str,
    callee: bool,
    scalar_count: usize,
) -> Result<CodeRecord, receipt::capability::Capability> {
    let raw = pressure_raw(triple, callee, scalar_count);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the cast pressure instance verifies");
    generate(body, abis, options())
}

fn text_bytes(bytes: &[u8]) -> Vec<u8> {
    let object = object::File::parse(bytes).expect("the cast pressure object parses");
    let section = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Text)
        .expect("the cast pressure object has a text section");
    section.data().expect("the text section has bytes").to_vec()
}

fn a64_words(bytes: &[u8]) -> impl Iterator<Item = u32> + '_ {
    bytes
        .as_chunks::<4>()
        .0
        .iter()
        .copied()
        .map(u32::from_le_bytes)
}

fn movz64(word: u32) -> Option<(usize, u64)> {
    if word & 0xff80_0000 != 0xd280_0000 {
        return None;
    }
    let shift = u64::from((word >> 21) & 3) * 16;
    let immediate = u64::from((word >> 5) & 0xffff) << shift;
    Some(((word & 31) as usize, immediate))
}

fn sp_store64(word: u32) -> Option<(i32, usize)> {
    if word & 0xffe0_0000 != 0xf800_0000 || (word >> 5) & 31 != 31 {
        return None;
    }
    let raw = i32::try_from((word >> 12) & 0x1ff).expect("the immediate fits i32");
    let offset = if raw & 0x100 != 0 { raw - 0x200 } else { raw };
    Some((offset, (word & 31) as usize))
}

fn sp_load64(word: u32) -> Option<i32> {
    if word & 0xffe0_0000 != 0xf840_0000 || (word >> 5) & 31 != 31 {
        return None;
    }
    let raw = i32::try_from((word >> 12) & 0x1ff).expect("the immediate fits i32");
    Some(if raw & 0x100 != 0 { raw - 0x200 } else { raw })
}

fn is_blr(word: u32) -> bool {
    word & 0xffff_fc1f == 0xd63f_0000
}

fn caller_call_shape(
    immediates: &[Option<u64>; 32],
    outgoing: &[Option<usize>; 3],
    scalar_count: usize,
) -> bool {
    let scalar_values = (0..scalar_count).all(|register| {
        immediates[register] == Some(u64::try_from(register).expect("small index") + 1)
    });
    let aggregate_slots = outgoing.iter().all(Option::is_some);
    let trailing_slot = outgoing[2].is_some_and(|source| immediates[source] == Some(10));
    let padding = scalar_count != 7 || immediates[7] == Some(0);
    scalar_values && padding && aggregate_slots && trailing_slot
}

fn note_possible_register_write(immediates: &mut [Option<u64>; 32], word: u32) {
    if let Some((register, immediate)) = movz64(word) {
        immediates[register] = Some(immediate);
    } else if (word & 31) < 8 {
        immediates[(word & 31) as usize] = None;
    }
}

fn caller_shape_matches(text: &[u8], scalar_count: usize) -> bool {
    let mut immediates = [None; 32];
    let mut outgoing = [None; 3];
    for word in a64_words(text) {
        if is_blr(word) {
            return caller_call_shape(&immediates, &outgoing, scalar_count);
        }
        note_possible_register_write(&mut immediates, word);
        if let Some((offset, source)) = sp_store64(word)
            && matches!(offset, 0 | 8 | 16)
        {
            let index = usize::try_from(offset / 8).expect("the slot index is positive");
            outgoing[index] = Some(source);
        }
    }
    false
}

fn callee_shape_matches(text: &[u8]) -> bool {
    let words: Vec<u32> = a64_words(text).collect();
    let fixed_frame = words.get(..3) == Some(&[0xa9bf_7bfd, 0x9100_03fd, 0xd100_43ff]);
    let incoming: Vec<i32> = words
        .iter()
        .filter_map(|word| sp_load64(*word))
        .filter(|offset| *offset >= 0)
        .take(3)
        .collect();
    fixed_frame && incoming == [32, 40, 48]
}

fn check_pressure_object_case(triple: &str, callee: bool, scalar_count: usize) {
    let record = pressure_record(triple, callee, scalar_count)
        .expect("AArch64 pressure generation succeeds");
    let text = text_bytes(&object_bytes(&record));
    let matches = if callee {
        callee_shape_matches(&text)
    } else {
        caller_shape_matches(&text, scalar_count)
    };
    assert!(
        matches,
        "the {triple} pressure object has the wrong caller/callee stack shape"
    );
}

fn check_aarch64_pressure_object_shape() {
    for triple in [AARCH64_LINUX, AARCH64_MACOS, AARCH64_WINDOWS] {
        for scalar_count in [7, 8] {
            check_pressure_object_case(triple, false, scalar_count);
            check_pressure_object_case(triple, true, scalar_count);
        }
    }
}

fn check_triple_word_pressure_is_fail_closed() {
    let mut cast = cast_arg(24);
    cast.mode = PassMode::Cast {
        pad_i32: false,
        cast: CastTarget {
            prefix: Vec::new(),
            rest_offset: None,
            rest: Reg {
                kind: RegKind::Integer,
                size: 8,
            },
            rest_size: 24,
            rest_consecutive: false,
        },
    };
    let mut abi = callee_abi(CALLER_SCALARS);
    abi.args[CALLER_SCALARS] = cast;
    abi.ret = scalar_arg();
    let mut layouts = cast_layouts();
    layouts.0[0].size = 24;
    let result = crate::abi::lower(
        &abi,
        &layouts,
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    );
    assert!(result.is_err(), "three uniform words lower under pressure");
}

fn check_pressure_signature_shape() {
    let lowered = crate::abi::lower(
        &callee_abi(CALLER_SCALARS),
        &cast_layouts(),
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    )
    .expect("the AArch64 pressure ABI lowers");
    let params = lowered
        .signature
        .params
        .iter()
        .map(|param| param.value_type)
        .collect::<Vec<_>>();
    assert_eq!(params.len(), CALLER_SCALARS + 4);
    assert!(params.iter().all(|ty| *ty == types::I64));
    let Passing::Cast(plan) = lowered.args[CALLER_SCALARS] else {
        panic!("the pressure argument is not a cast")
    };
    assert_eq!(plan.register_padding(), 1);
    assert_eq!(plan.piece_count(), 2);
}

#[test]
fn aarch64_pressure_object_shape() {
    check_aarch64_pressure_object_shape();
}

#[test]
fn triple_word_pressure_is_fail_closed() {
    check_triple_word_pressure_is_fail_closed();
}

#[test]
fn pressure_signature_shape() {
    check_pressure_signature_shape();
}
