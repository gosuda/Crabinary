use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiId, AbiRecord, AbiRecords, ArgAbi, Convention, Extension, PassMode};
use instance::body::{
    Body, BodyKind, Code, Linkage, Symbol, SymbolId, SymbolKind, TargetDescriptor, Visibility,
};
use instance::constant::{ConstId, ConstScalar, ConstValue, Constant};
use instance::layout::{Fields, LayoutId, Repr, Scalar};
use instance::mir::{BlockId, Operand, Rvalue};
use instance::record::RawInstance;
use instance::terminator::{Callee, TerminatorKind, UnwindAction};
use instance::verify::verify;
use object::Object;
use object::read::ObjectSection;
use receipt::digest::Digest;
use receipt::keys::Pin;

use super::cast_abi::{U64, cast_abi, cast_arg, cast_layouts, single};
use super::indirect_memory_arguments::assign;
use super::{AARCH64_LINUX, block, cpu_for_triple, object_bytes, options, place};
use crate::abi::Passing;
use crate::generate;

const TWO_WORDS: LayoutId = LayoutId(0);
const U128: LayoutId = LayoutId(2);
const WIDE_PRESSURE_SCALARS: usize = 4;

fn scalar_arg() -> ArgAbi {
    ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    }
}

fn wide_layouts() -> instance::layout::LayoutTable {
    let mut layouts = cast_layouts();
    layouts.0.push(single(
        16,
        16,
        Repr::Scalar(Scalar::Int {
            bits: 128,
            signed: false,
        }),
        Fields::Primitive,
    ));
    layouts
}

fn wide_pressure_caller_abi() -> AbiRecord {
    AbiRecord {
        convention: Convention::Rust,
        args: vec![cast_arg(16)],
        ret: scalar_arg(),
        variadic: false,
        fixed_count: 1,
        can_unwind: false,
    }
}

fn wide_pressure_abi(scalar_count: usize) -> AbiRecord {
    let scalar = scalar_arg();
    let wide = ArgAbi {
        layout: U128,
        mode: PassMode::Direct(Extension::None),
    };
    AbiRecord {
        convention: Convention::Rust,
        args: [scalar.clone(), wide]
            .into_iter()
            .chain((0..scalar_count).map(|_| scalar.clone()))
            .chain([cast_arg(16), scalar.clone()])
            .collect(),
        ret: scalar_arg(),
        variadic: false,
        fixed_count: u32::try_from(scalar_count + 4).expect("the count fits u32"),
        can_unwind: false,
    }
}

fn wide_pressure_caller_code(scalar_count: usize) -> Code {
    let trailing = u32::try_from(scalar_count + 2).expect("the trailing constant fits u32");
    let args = [Operand::Constant(ConstId(0)), Operand::Constant(ConstId(1))]
        .into_iter()
        .chain((0..scalar_count).map(|index| {
            Operand::Constant(ConstId(
                u32::try_from(index + 2).expect("the scalar constant fits u32"),
            ))
        }))
        .chain([
            Operand::Copy(place(1)),
            Operand::Constant(ConstId(trailing)),
        ])
        .collect();
    let call_block = block(TerminatorKind::Call {
        callee: Callee::Direct {
            symbol: SymbolId(0),
            abi: AbiId(1),
        },
        args,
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

fn wide_pressure_constants(scalar_count: usize) -> Vec<Constant> {
    let scalar = |layout, value| Constant {
        layout,
        value: ConstValue::Scalar(ConstScalar::Int(value)),
    };
    [scalar(U64, 1), scalar(U128, 2)]
        .into_iter()
        .chain((0..scalar_count).map(|index| {
            scalar(
                U64,
                u128::try_from(index + 3).expect("the scalar constant fits u128"),
            )
        }))
        .chain([scalar(U64, 10)])
        .collect()
}

fn wide_pressure_raw(scalar_count: usize) -> RawInstance {
    let body = Body {
        kind: BodyKind::Function(wide_pressure_caller_code(scalar_count)),
        symbol: "widepressurecaller".to_owned(),
        linkage: Linkage::External,
        visibility: Visibility::Hidden,
        section: None,
        layouts: wide_layouts(),
        constants: wide_pressure_constants(scalar_count),
        allocations: Vec::new(),
        symbols: vec![Symbol {
            name: "widepressurecallee".to_owned(),
            kind: SymbolKind::Function,
            weak: false,
        }],
        files: vec!["src/lib.rs".to_owned()],
        comp_dir: String::new(),
        target: TargetDescriptor {
            triple: AARCH64_LINUX.to_owned(),
            cpu: cpu_for_triple(AARCH64_LINUX).to_owned(),
            features: Vec::new(),
            pic: true,
        },
    };
    RawInstance {
        pin: Pin::new(Digest::of(b"crab generate cast ABI wide pressure test")),
        body,
        abis: AbiRecords(vec![
            wide_pressure_caller_abi(),
            wide_pressure_abi(scalar_count),
        ]),
    }
}

fn wide_pressure_text() -> Vec<u8> {
    let raw = wide_pressure_raw(WIDE_PRESSURE_SCALARS);
    let pin = raw.pin;
    let (body, abis) = verify(raw, &pin).expect("the wide pressure instance verifies");
    let record = generate(body, abis, options()).expect("wide pressure generation succeeds");
    let bytes = object_bytes(&record);
    let object = object::File::parse(bytes.as_slice()).expect("the wide pressure object parses");
    let section = object
        .sections()
        .find(|section| section.kind() == object::SectionKind::Text)
        .expect("the wide pressure object has a text section");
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

fn sp_store64(word: u32) -> Option<i32> {
    if word & 0xffe0_0000 != 0xf800_0000 || (word >> 5) & 31 != 31 {
        return None;
    }
    let raw = i32::try_from((word >> 12) & 0x1ff).expect("the immediate fits i32");
    Some(if raw & 0x100 != 0 { raw - 0x200 } else { raw })
}

fn is_call(word: u32) -> bool {
    word & 0xffff_fc1f == 0xd63f_0000 || word & 0xfc00_0000 == 0x9400_0000
}

fn check_wide_pressure_object_shape() {
    let mut outgoing = Vec::new();
    for word in a64_words(&wide_pressure_text()) {
        if is_call(word) {
            break;
        }
        if let Some(offset) = sp_store64(word)
            && matches!(offset, 0 | 8 | 16 | 24)
        {
            outgoing.push(offset);
        }
    }
    assert_eq!(outgoing, [0, 8, 16]);
}

fn check_aarch64_spilled_wide_integer_exhausts_registers() {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    let wide = ArgAbi {
        layout: U128,
        mode: PassMode::Direct(Extension::None),
    };
    let mut abi = cast_abi(16);
    abi.ret = scalar.clone();
    abi.args = (0..7)
        .map(|_| scalar.clone())
        .chain([wide, cast_arg(16), scalar.clone()])
        .collect();
    abi.fixed_count = 10;
    let lowered = crate::abi::lower(
        &abi,
        &wide_layouts(),
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    )
    .expect("the spilled wide-integer pressure ABI lowers");
    let Passing::Cast(plan) = lowered.args[8] else {
        panic!("the pressure argument is not a cast")
    };
    assert_eq!(plan.register_padding(), 0);
    assert_eq!(lowered.signature.params.len(), 11);
}

fn check_aarch64_apple_wide_integer_pressure_uses_x7_padding() {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    let wide = ArgAbi {
        layout: U128,
        mode: PassMode::Direct(Extension::None),
    };
    let mut abi = cast_abi(16);
    abi.ret = scalar.clone();
    abi.args = [scalar.clone(), wide]
        .into_iter()
        .chain((0..4).map(|_| scalar.clone()))
        .chain([cast_arg(16), scalar.clone()])
        .collect();
    abi.fixed_count = 8;
    let lowered = crate::abi::lower(
        &abi,
        &wide_layouts(),
        CallConv::AppleAarch64,
        &"aarch64-apple-darwin"
            .parse()
            .expect("the AArch64 Apple triple parses"),
    )
    .expect("the Apple wide-integer pressure ABI lowers");
    let Passing::Cast(plan) = lowered.args[6] else {
        panic!("the pressure argument is not a cast")
    };
    assert_eq!(plan.register_padding(), 1);
    assert_eq!(lowered.signature.params.len(), 10);
}

fn check_aarch64_wide_integer_odd_skip_pressures_cast() {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    let wide = ArgAbi {
        layout: LayoutId(2),
        mode: PassMode::Direct(Extension::None),
    };
    let mut layouts = cast_layouts();
    layouts.0.push(single(
        16,
        16,
        Repr::Scalar(Scalar::Int {
            bits: 128,
            signed: false,
        }),
        Fields::Primitive,
    ));
    for scalar_count in [3usize, 4] {
        let mut abi = cast_abi(16);
        abi.ret = scalar.clone();
        abi.args = [scalar.clone(), wide.clone()]
            .into_iter()
            .chain((0..scalar_count).map(|_| scalar.clone()))
            .chain([cast_arg(16), scalar.clone()])
            .collect();
        abi.fixed_count = u32::try_from(scalar_count + 4).expect("the count fits u32");
        let lowered = crate::abi::lower(
            &abi,
            &layouts,
            CallConv::SystemV,
            &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
        )
        .expect("the wide-integer pressure ABI lowers");
        let Passing::Cast(plan) = lowered.args[scalar_count + 2] else {
            panic!("the pressure argument is not a cast")
        };
        let expected_padding = u32::from(scalar_count == 3);
        assert_eq!(
            plan.register_padding(),
            expected_padding,
            "scalar count {scalar_count} has wrong padding"
        );
        assert_eq!(
            lowered.signature.params.len(),
            9,
            "scalar count {scalar_count} has wrong machine parameters"
        );
    }
}

fn check_aarch64_windows_spilled_wide_integer_uses_x7_padding() {
    let scalar = scalar_arg();
    let wide = ArgAbi {
        layout: U128,
        mode: PassMode::Direct(Extension::None),
    };
    let mut abi = cast_abi(16);
    abi.ret = scalar.clone();
    abi.args = (0..7)
        .map(|_| scalar.clone())
        .chain([wide, cast_arg(16), scalar.clone()])
        .collect();
    abi.fixed_count = 10;
    let lowered = crate::abi::lower(
        &abi,
        &wide_layouts(),
        CallConv::WindowsFastcall,
        &"aarch64-pc-windows-msvc"
            .parse()
            .expect("the AArch64 Windows triple parses"),
    )
    .expect("the Windows spilled wide-integer pressure ABI lowers");
    let Passing::Cast(plan) = lowered.args[8] else {
        panic!("the pressure argument is not a cast")
    };
    assert_eq!(plan.register_padding(), 1);
    assert_eq!(lowered.signature.params.len(), 12);
}

#[test]
fn aarch64_wide_integer_odd_skip_pressures_cast() {
    check_aarch64_wide_integer_odd_skip_pressures_cast();
}

#[test]
fn aarch64_wide_pressure_object_shape() {
    check_wide_pressure_object_shape();
}

#[test]
fn aarch64_spilled_wide_integer_exhausts_registers() {
    check_aarch64_spilled_wide_integer_exhausts_registers();
}

#[test]
fn aarch64_apple_wide_integer_pressure_uses_x7_padding() {
    check_aarch64_apple_wide_integer_pressure_uses_x7_padding();
}

#[test]
fn aarch64_windows_spilled_wide_integer_uses_x7_padding() {
    check_aarch64_windows_spilled_wide_integer_uses_x7_padding();
}
