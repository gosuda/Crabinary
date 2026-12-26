use cranelift_codegen::isa::CallConv;
use instance::abi::{ArgAbi, CastTarget, Extension, PassMode, Reg, RegKind};
use instance::layout::{Fields, LayoutId, Repr, Scalar};

use super::cast_abi::{U64, cast_abi, cast_arg, cast_layouts, single};
use super::{AARCH64_LINUX, X86_64_LINUX};
use crate::abi::Passing;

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

fn check_aarch64_uniform_word_cast_stack_pressure_lowers() {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    for scalar_count in [6, 7, 8] {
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
        let lowered = result.unwrap_or_else(|_| {
            panic!("AArch64 uniform-word pressure shape {scalar_count} is rejected")
        });
        let Passing::Cast(plan) = lowered.args[usize::try_from(scalar_count).expect("small count")]
        else {
            panic!("AArch64 pressure shape {scalar_count} is not a cast")
        };
        let expected_padding = u32::from(scalar_count == 7);
        assert_eq!(
            plan.register_padding(),
            expected_padding,
            "AArch64 pressure shape {scalar_count} has wrong register padding"
        );
        let expected_params = usize::try_from(scalar_count + expected_padding + 3)
            .expect("the parameter count fits usize");
        assert_eq!(
            lowered.signature.params.len(),
            expected_params,
            "AArch64 pressure shape {scalar_count} has wrong machine parameters"
        );
    }
}

fn cast_mode(kind: RegKind, size: u64, rest_size: u64, prefix: Vec<Reg>) -> PassMode {
    PassMode::Cast {
        pad_i32: false,
        cast: CastTarget {
            prefix,
            rest_offset: None,
            rest: Reg { kind, size },
            rest_size,
            rest_consecutive: false,
        },
    }
}

fn aarch64_integer_pressure_result(
    layouts: &instance::layout::LayoutTable,
    mode: PassMode,
) -> bool {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    let cast = ArgAbi {
        layout: LayoutId(0),
        mode,
    };
    let mut baseline = cast_abi(16);
    baseline.ret = scalar.clone();
    baseline.args = vec![cast.clone()];
    baseline.fixed_count = 1;
    assert!(
        crate::abi::lower(
            &baseline,
            layouts,
            CallConv::SystemV,
            &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
        )
        .is_ok(),
        "the non-pressure cast shape does not lower"
    );
    let mut abi = cast_abi(16);
    abi.ret = scalar.clone();
    abi.args = (0..7)
        .map(|_| scalar.clone())
        .chain([cast, scalar.clone()])
        .collect();
    abi.fixed_count = 9;
    crate::abi::lower(
        &abi,
        layouts,
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    )
    .is_err()
}

fn check_aarch64_nonuniform_integer_cast_pressure_is_fail_closed() {
    let narrow = cast_mode(RegKind::Integer, 4, 16, Vec::new());
    assert!(
        aarch64_integer_pressure_result(&cast_layouts(), narrow),
        "narrow pieces lower under AArch64 integer pressure"
    );

    let mixed = cast_mode(
        RegKind::Integer,
        8,
        16,
        vec![Reg {
            kind: RegKind::Float,
            size: 8,
        }],
    );
    let mut mixed_layouts = cast_layouts();
    mixed_layouts.0[0].size = 24;
    assert!(
        aarch64_integer_pressure_result(&mixed_layouts, mixed),
        "mixed pieces lower under AArch64 integer pressure"
    );
}

fn check_aarch64_consecutive_narrow_cast_pressure_is_fail_closed() {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    let narrow = ArgAbi {
        layout: LayoutId(0),
        mode: cast_mode(RegKind::Integer, 4, 16, Vec::new()),
    };
    let mut abi = cast_abi(16);
    abi.ret = scalar.clone();
    abi.args = (0..7)
        .map(|_| scalar.clone())
        .chain([cast_arg(16), narrow])
        .collect();
    abi.fixed_count = 9;
    let result = crate::abi::lower(
        &abi,
        &cast_layouts(),
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    );
    assert!(
        result.is_err(),
        "narrow pieces lower after an AArch64 whole-stack cast"
    );
}

fn check_aarch64_gapped_uniform_word_cast_pressure_is_fail_closed() {
    let word = Reg {
        kind: RegKind::Integer,
        size: 8,
    };
    let mut mode = cast_mode(RegKind::Integer, 8, 8, vec![word]);
    let PassMode::Cast { cast, .. } = &mut mode else {
        panic!("the mode is a cast")
    };
    cast.rest_offset = Some(16);
    let mut layouts = cast_layouts();
    layouts.0[0].size = 24;
    assert!(
        aarch64_integer_pressure_result(&layouts, mode),
        "gapped uniform words lower under AArch64 integer pressure"
    );
}

fn check_aarch64_float_cast_pressure_is_fail_closed() {
    let scalar = ArgAbi {
        layout: LayoutId(2),
        mode: PassMode::Direct(Extension::None),
    };
    let cast = ArgAbi {
        layout: LayoutId(0),
        mode: cast_mode(RegKind::Float, 8, 16, Vec::new()),
    };
    let mut layouts = cast_layouts();
    layouts.0.push(single(
        8,
        8,
        Repr::Scalar(Scalar::Float { bits: 64 }),
        Fields::Primitive,
    ));
    let mut baseline = cast_abi(16);
    baseline.ret = scalar.clone();
    baseline.args = vec![cast.clone()];
    baseline.fixed_count = 1;
    assert!(
        crate::abi::lower(
            &baseline,
            &layouts,
            CallConv::SystemV,
            &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
        )
        .is_ok(),
        "the non-pressure float cast shape does not lower"
    );
    let mut abi = cast_abi(16);
    abi.ret = scalar.clone();
    abi.args = (0..7).map(|_| scalar.clone()).chain([cast]).collect();
    abi.fixed_count = 8;
    let result = crate::abi::lower(
        &abi,
        &layouts,
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    );
    assert!(
        result.is_err(),
        "float pieces lower under AArch64 float pressure"
    );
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
fn aarch64_uniform_word_cast_stack_pressure_lowers() {
    check_aarch64_uniform_word_cast_stack_pressure_lowers();
}

#[test]
fn cast_float_register_pressure_is_fail_closed() {
    check_cast_float_register_pressure_is_fail_closed();
}

#[test]
fn aarch64_nonuniform_integer_cast_pressure_is_fail_closed() {
    check_aarch64_nonuniform_integer_cast_pressure_is_fail_closed();
}

#[test]
fn aarch64_consecutive_narrow_cast_pressure_is_fail_closed() {
    check_aarch64_consecutive_narrow_cast_pressure_is_fail_closed();
}

#[test]
fn aarch64_gapped_uniform_word_cast_pressure_is_fail_closed() {
    check_aarch64_gapped_uniform_word_cast_pressure_is_fail_closed();
}

#[test]
fn aarch64_float_cast_pressure_is_fail_closed() {
    check_aarch64_float_cast_pressure_is_fail_closed();
}

#[test]
fn single_piece_cast_register_pressure_is_fail_closed() {
    check_single_piece_cast_register_pressure_is_fail_closed();
}

#[test]
fn scoped_cast_piece_limit_is_fail_closed() {
    check_scoped_cast_piece_limit_is_fail_closed();
}
