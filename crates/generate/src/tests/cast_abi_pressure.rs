use cranelift_codegen::isa::CallConv;
use instance::abi::{ArgAbi, CastTarget, Extension, PassMode, Reg, RegKind};
use instance::layout::{Fields, LayoutId, Repr, Scalar};

use super::cast_abi::{U64, cast_abi, cast_arg, cast_layouts, single};
use super::{AARCH64_LINUX, X86_64_LINUX};

fn check_cast_register_pressure_is_fail_closed() {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    for (scalar_count, expect_error) in [(4, false), (5, true), (6, true)] {
        let mut abi = cast_abi(16);
        abi.args = (0..scalar_count)
            .map(|_| scalar.clone())
            .chain([cast_arg(16)])
            .collect();
        abi.fixed_count = scalar_count + 1;
        let result = crate::abi::lower(
            &abi,
            &cast_layouts(),
            CallConv::SystemV,
            &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
        );
        assert_eq!(
            result.is_err(),
            expect_error,
            "register-pressure shape {scalar_count} has the wrong outcome"
        );
    }
}

fn check_cast_float_register_pressure_is_fail_closed() {
    let scalar = ArgAbi {
        layout: LayoutId(2),
        mode: PassMode::Direct(Extension::None),
    };
    let mut float_cast = cast_arg(16);
    float_cast.mode = PassMode::Cast {
        pad_i32: false,
        cast: CastTarget {
            prefix: Vec::new(),
            rest_offset: None,
            rest: Reg {
                kind: RegKind::Float,
                size: 8,
            },
            rest_size: 16,
            rest_consecutive: false,
        },
    };
    for (scalar_count, expect_error) in [(6, false), (7, true), (8, true)] {
        let mut abi = cast_abi(16);
        abi.args = (0..scalar_count)
            .map(|_| scalar.clone())
            .chain([float_cast.clone()])
            .collect();
        abi.fixed_count = scalar_count + 1;
        let mut layouts = cast_layouts();
        layouts.0.push(single(
            8,
            8,
            Repr::Scalar(Scalar::Float { bits: 64 }),
            Fields::Primitive,
        ));
        let result = crate::abi::lower(
            &abi,
            &layouts,
            CallConv::SystemV,
            &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
        );
        assert_eq!(
            result.is_err(),
            expect_error,
            "float register-pressure shape {scalar_count} has the wrong outcome"
        );
    }
}

fn check_single_piece_cast_register_pressure_is_fail_closed() {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    let mut layouts = cast_layouts();
    layouts.0[0].size = 8;
    for (scalar_count, expect_error) in [(5, false), (6, true)] {
        let mut abi = cast_abi(8);
        abi.args = (0..scalar_count)
            .map(|_| scalar.clone())
            .chain([cast_arg(8)])
            .collect();
        abi.fixed_count = scalar_count + 1;
        let result = crate::abi::lower(
            &abi,
            &layouts,
            CallConv::SystemV,
            &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
        );
        assert_eq!(
            result.is_err(),
            expect_error,
            "single-piece register-pressure shape {scalar_count} has the wrong outcome"
        );
    }
}

fn check_aarch64_cast_register_pressure_is_fail_closed() {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    for (scalar_count, expect_error) in [(6, false), (7, true)] {
        let mut abi = cast_abi(16);
        abi.args = (0..scalar_count)
            .map(|_| scalar.clone())
            .chain([cast_arg(16), scalar.clone()])
            .collect();
        abi.fixed_count = scalar_count + 2;
        let result = crate::abi::lower(
            &abi,
            &cast_layouts(),
            CallConv::SystemV,
            &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
        );
        assert_eq!(
            result.is_err(),
            expect_error,
            "AArch64 register-pressure shape {scalar_count} has the wrong outcome"
        );
    }
}

fn check_scoped_cast_piece_limit_is_fail_closed() {
    let mut layouts = cast_layouts();
    layouts.0[0].size = 72;
    layouts.0[0].align = 8;
    let cast = CastTarget {
        prefix: vec![Reg {
            kind: RegKind::Float,
            size: 8,
        }],
        rest_offset: None,
        rest: Reg {
            kind: RegKind::Integer,
            size: 8,
        },
        rest_size: 64,
        rest_consecutive: false,
    };
    let mode = PassMode::Cast {
        pad_i32: false,
        cast,
    };
    let mut abi = cast_abi(16);
    abi.args[0].mode = mode.clone();
    abi.ret.mode = mode;
    let result = crate::abi::lower(
        &abi,
        &layouts,
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    );
    assert!(result.is_err(), "the scoped cast piece limit lowers");
}

#[test]
fn cast_register_pressure_is_fail_closed() {
    check_cast_register_pressure_is_fail_closed();
}

#[test]
fn aarch64_cast_register_pressure_is_fail_closed() {
    check_aarch64_cast_register_pressure_is_fail_closed();
}

#[test]
fn cast_float_register_pressure_is_fail_closed() {
    check_cast_float_register_pressure_is_fail_closed();
}

#[test]
fn single_piece_cast_register_pressure_is_fail_closed() {
    check_single_piece_cast_register_pressure_is_fail_closed();
}

#[test]
fn scoped_cast_piece_limit_is_fail_closed() {
    check_scoped_cast_piece_limit_is_fail_closed();
}
