use cranelift_codegen::ir::types;
use instance::abi::{CastTarget, Reg, RegKind};

use super::cast_abi_partial::{
    aarch64_exact_copy_count_after_call, cast_mode, lower_partial, partial_record, text_bytes,
};
use super::{AARCH64_LINUX, X86_64_LINUX, object_bytes};

fn nonpower_cast(size: u64) -> CastTarget {
    CastTarget {
        prefix: Vec::new(),
        rest_offset: None,
        rest: Reg {
            kind: RegKind::Integer,
            size,
        },
        rest_size: size,
        rest_consecutive: false,
    }
}

fn prefixed_nonpower_cast(rest_size: u64) -> CastTarget {
    CastTarget {
        prefix: vec![Reg {
            kind: RegKind::Integer,
            size: 8,
        }],
        rest_offset: None,
        rest: Reg {
            kind: RegKind::Integer,
            size: rest_size,
        },
        rest_size,
        rest_consecutive: false,
    }
}

fn machine_type(size: u64) -> cranelift_codegen::ir::Type {
    match size {
        3 => types::I32,
        5..=7 => types::I64,
        _ => unreachable!("the test only uses non-power-of-two sizes"),
    }
}

fn check_unprefixed_nonpower_integer_registers_use_machine_scalars() {
    for size in [3, 5, 6, 7] {
        let signature = lower_partial(size, cast_mode(nonpower_cast(size))).unwrap_or_else(|_| {
            panic!("a non-power-of-two integer register for size {size} does not lower")
        });
        let expected = [machine_type(size)];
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
        assert_eq!(params, expected, "wrong argument shape for size {size}");
        assert_eq!(returns, expected, "wrong return shape for size {size}");
    }
}

fn check_prefixed_nonpower_integer_registers_use_machine_scalars() {
    for rest_size in [3, 5, 6, 7] {
        let size = 8 + rest_size;
        let signature = lower_partial(size, cast_mode(prefixed_nonpower_cast(rest_size)))
            .unwrap_or_else(|_| {
                panic!(
                    "a prefixed non-power-of-two integer register for size {size} does not lower"
                )
            });
        let expected = [types::I64, machine_type(rest_size)];
        let params = signature
            .signature
            .params
            .iter()
            .map(|param| param.value_type)
            .collect::<Vec<_>>();
        assert_eq!(params, expected, "wrong argument shape for size {size}");
    }
}

fn check_nonpower_integer_registers_reject_unsafe_shapes() {
    let mut repeated = nonpower_cast(3);
    repeated.rest_size = 6;
    let mut partial = nonpower_cast(3);
    partial.rest_size = 2;
    let only_prefix = CastTarget {
        prefix: vec![Reg {
            kind: RegKind::Integer,
            size: 3,
        }],
        rest_offset: None,
        rest: Reg {
            kind: RegKind::Integer,
            size: 8,
        },
        rest_size: 0,
        rest_consecutive: false,
    };
    let mut float = nonpower_cast(3);
    float.rest.kind = RegKind::Float;
    let mut vector = nonpower_cast(3);
    vector.rest.kind = RegKind::Vector;
    let mut explicit_offset = nonpower_cast(3);
    explicit_offset.rest_offset = Some(0);
    let mut gapped = prefixed_nonpower_cast(5);
    gapped.prefix[0].size = 4;
    let oversized = nonpower_cast(9);
    for (size, cast) in [
        (6, repeated),
        (3, partial),
        (3, only_prefix),
        (3, float),
        (3, vector),
        (3, explicit_offset),
        (13, gapped),
        (9, oversized),
    ] {
        assert!(
            lower_partial(size, cast_mode(cast)).is_err(),
            "an unsafe non-power-of-two shape for size {size} lowers"
        );
    }
}

fn check_nonpower_object_uses_bounded_scratch_copies() {
    let record = partial_record(AARCH64_LINUX, 3, cast_mode(nonpower_cast(3)))
        .expect("non-power cast generation succeeds");
    let bytes = object_bytes(&record);
    assert!(
        aarch64_exact_copy_count_after_call(&text_bytes(&bytes)) >= 3,
        "the non-power result is not copied through bounded scratch memory"
    );
}

fn check_nonpower_x86_objects_cover_unprefixed_and_prefixed_shapes() {
    for (size, cast) in [
        (3, nonpower_cast(3)),
        (11, prefixed_nonpower_cast(3)),
        (13, prefixed_nonpower_cast(5)),
        (15, prefixed_nonpower_cast(7)),
    ] {
        let record = partial_record(X86_64_LINUX, size, cast_mode(cast))
            .expect("x86 non-power cast generation succeeds");
        let bytes = object_bytes(&record);
        object::File::parse(bytes.as_slice()).expect("the x86 non-power object parses");
    }
}

#[test]
fn unprefixed_nonpower_integer_registers_use_machine_scalars() {
    check_unprefixed_nonpower_integer_registers_use_machine_scalars();
}

#[test]
fn prefixed_nonpower_integer_registers_use_machine_scalars() {
    check_prefixed_nonpower_integer_registers_use_machine_scalars();
}

#[test]
fn nonpower_integer_registers_reject_unsafe_shapes() {
    check_nonpower_integer_registers_reject_unsafe_shapes();
}

#[test]
fn nonpower_object_uses_bounded_scratch_copies() {
    check_nonpower_object_uses_bounded_scratch_copies();
}

#[test]
fn nonpower_x86_objects_cover_unprefixed_and_prefixed_shapes() {
    check_nonpower_x86_objects_cover_unprefixed_and_prefixed_shapes();
}
