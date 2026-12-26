use cranelift_codegen::ir::types;
use cranelift_codegen::isa::CallConv;
use instance::abi::{ArgAbi, CastTarget, Extension, PassMode, Reg, RegKind};
use instance::layout::{Fields, LayoutId, Repr, Scalar};
use object::BinaryFormat;

use super::cast_abi::single;
use super::cast_abi_partial::{
    cast_mode, lower_partial, partial_abi, partial_layouts, partial_record,
};
use super::{AARCH64_LINUX, object_bytes};

const X86_64_MACOS: &str = "x86_64-apple-darwin";
const AARCH64_MACOS: &str = "aarch64-apple-darwin";
const X86_64_WINDOWS: &str = "x86_64-pc-windows-msvc";
const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const AARCH64_ANDROID: &str = "aarch64-linux-android";
const AARCH64_IOS: &str = "aarch64-apple-ios";
const AARCH64_IOS_SIM: &str = "aarch64-apple-ios-sim";
const X86_64_IOS_SIM: &str = "x86_64-apple-ios";
const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";

fn vector_cast(unit_size: u64, rest_size: u64) -> CastTarget {
    CastTarget {
        prefix: Vec::new(),
        rest_offset: None,
        rest: Reg {
            kind: RegKind::Vector,
            size: unit_size,
        },
        rest_size,
        rest_consecutive: false,
    }
}

fn vector_mode(rest_size: u64) -> PassMode {
    cast_mode(vector_cast(16, rest_size))
}

fn check_exact_vector_piece_uses_a_128_bit_vector() {
    let signature = lower_partial(16, vector_mode(16)).expect("the vector cast lowers");
    let params = signature
        .signature
        .params
        .iter()
        .map(|param| param.value_type)
        .collect::<Vec<_>>();
    let returns = signature
        .signature
        .returns
        .iter()
        .map(|param| param.value_type)
        .collect::<Vec<_>>();
    assert_eq!(params, [types::I8X16]);
    assert_eq!(returns, [types::I8X16]);
}

fn check_vector_piece_objects_cover_the_object_matrix() {
    for (triple, format) in [
        (X86_64_LINUX, BinaryFormat::Elf),
        (AARCH64_LINUX, BinaryFormat::Elf),
        (X86_64_MACOS, BinaryFormat::MachO),
        (AARCH64_MACOS, BinaryFormat::MachO),
        (X86_64_WINDOWS, BinaryFormat::Coff),
        (AARCH64_WINDOWS, BinaryFormat::Coff),
        (AARCH64_ANDROID, BinaryFormat::Elf),
        (AARCH64_IOS, BinaryFormat::MachO),
        (AARCH64_IOS_SIM, BinaryFormat::MachO),
        (X86_64_IOS_SIM, BinaryFormat::MachO),
    ] {
        let record = partial_record(triple, 16, vector_mode(16))
            .unwrap_or_else(|_| panic!("vector cast generation fails for {triple}"));
        let bytes = object_bytes(&record);
        let object = object::File::parse(bytes.as_slice()).expect("the vector cast object parses");
        assert_eq!(object.format(), format, "wrong object format for {triple}");
    }
}

fn check_unverified_vector_shapes_are_typed_refusals() {
    for (size, unit_size, rest_size, label) in [
        (8, 8, 8, "a narrow vector"),
        (32, 32, 32, "a wide vector"),
        (16, 16, 12, "a partial vector"),
        (32, 16, 32, "a repeated vector"),
    ] {
        assert!(
            lower_partial(size, cast_mode(vector_cast(unit_size, rest_size))).is_err(),
            "{label} cast lowers"
        );
    }
}

fn check_vector_prefixes_and_explicit_offsets_are_typed_refusals() {
    let mut prefixed = vector_cast(16, 16);
    prefixed.prefix.push(Reg {
        kind: RegKind::Vector,
        size: 16,
    });
    prefixed.rest_size = 0;
    assert!(
        lower_partial(16, cast_mode(prefixed)).is_err(),
        "a vector-only prefix lowers"
    );

    let mut mixed = vector_cast(16, 16);
    mixed.prefix.push(Reg {
        kind: RegKind::Integer,
        size: 8,
    });
    assert!(
        lower_partial(32, cast_mode(mixed)).is_err(),
        "an integer-prefixed vector rest lowers"
    );

    let mut explicit = vector_cast(16, 16);
    explicit.rest_offset = Some(0);
    assert!(
        lower_partial(16, cast_mode(explicit)).is_err(),
        "an explicitly offset vector rest lowers"
    );
}

fn check_vector_piece_register_pressure_is_fail_closed() {
    let scalar = ArgAbi {
        layout: LayoutId(2),
        mode: PassMode::Direct(Extension::None),
    };
    let cast = ArgAbi {
        layout: LayoutId(0),
        mode: vector_mode(16),
    };
    let mut layouts = partial_layouts(16);
    layouts.0.push(single(
        8,
        8,
        Repr::Scalar(Scalar::Float { bits: 64 }),
        Fields::Primitive,
    ));
    for (float_count, expect_error) in [(7, false), (8, true)] {
        let mut abi = partial_abi(vector_mode(16));
        abi.args = (0..float_count)
            .map(|_| scalar.clone())
            .chain([cast.clone()])
            .collect();
        abi.fixed_count = float_count + 1;
        let result = crate::abi::lower(
            &abi,
            &layouts,
            CallConv::SystemV,
            &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
        );
        assert_eq!(
            result.is_err(),
            expect_error,
            "vector pressure shape {float_count} has the wrong outcome"
        );
    }
}

fn check_aarch64_single_vector_consumes_a_vector_register() {
    let scalar = ArgAbi {
        layout: LayoutId(2),
        mode: PassMode::Direct(Extension::None),
    };
    let vector = ArgAbi {
        layout: LayoutId(0),
        mode: vector_mode(16),
    };
    let float_pair = ArgAbi {
        layout: LayoutId(0),
        mode: cast_mode(CastTarget {
            prefix: Vec::new(),
            rest_offset: None,
            rest: Reg {
                kind: RegKind::Float,
                size: 8,
            },
            rest_size: 16,
            rest_consecutive: false,
        }),
    };
    let mut layouts = partial_layouts(16);
    layouts.0.push(single(
        8,
        8,
        Repr::Scalar(Scalar::Float { bits: 64 }),
        Fields::Primitive,
    ));
    for (float_count, expect_error) in [(5, false), (6, true)] {
        let mut abi = partial_abi(vector_mode(16));
        abi.ret = scalar.clone();
        abi.args = (0..float_count)
            .map(|_| scalar.clone())
            .chain([vector.clone(), float_pair.clone()])
            .collect();
        abi.fixed_count = float_count + 2;
        let result = crate::abi::lower(
            &abi,
            &layouts,
            CallConv::SystemV,
            &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
        );
        assert_eq!(
            result.is_err(),
            expect_error,
            "AArch64 vector pressure shape {float_count} has the wrong outcome"
        );
    }
}

#[test]
fn exact_vector_piece_uses_a_128_bit_vector() {
    check_exact_vector_piece_uses_a_128_bit_vector();
}

#[test]
fn vector_piece_objects_cover_the_object_matrix() {
    check_vector_piece_objects_cover_the_object_matrix();
}

#[test]
fn unverified_vector_shapes_are_typed_refusals() {
    check_unverified_vector_shapes_are_typed_refusals();
}

#[test]
fn vector_prefixes_and_explicit_offsets_are_typed_refusals() {
    check_vector_prefixes_and_explicit_offsets_are_typed_refusals();
}

#[test]
fn vector_piece_register_pressure_is_fail_closed() {
    check_vector_piece_register_pressure_is_fail_closed();
}

#[test]
fn aarch64_single_vector_consumes_a_vector_register() {
    check_aarch64_single_vector_consumes_a_vector_register();
}
