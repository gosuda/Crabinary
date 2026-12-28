use cranelift_codegen::ir::{Type, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, CastTarget, Convention, Extension, PassMode, Reg, RegKind};
use instance::layout::{Field, Fields, LayoutId, LayoutTable, Repr, Scalar, Tail};

use super::cast_abi::single;

pub(super) const HFA2: LayoutId = LayoutId(0);
const F64_LAYOUT: LayoutId = LayoutId(1);
const HFA5: LayoutId = LayoutId(2);
pub(super) const AARCH64_LINUX: &str = "aarch64-unknown-linux-gnu";
pub(super) const AARCH64_MACOS: &str = "aarch64-apple-darwin";
pub(super) const AARCH64_WINDOWS: &str = "aarch64-pc-windows-msvc";
const AARCH64_ANDROID: &str = "aarch64-linux-android";
const AARCH64_IOS: &str = "aarch64-apple-ios";
const AARCH64_IOS_SIM: &str = "aarch64-apple-ios-sim";
const X86_64_LINUX: &str = "x86_64-unknown-linux-gnu";

pub(super) fn hfa_layouts() -> LayoutTable {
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
    let five = single(
        40,
        8,
        Repr::Memory(Tail::Sized),
        Fields::Offsets(
            (0..5u64)
                .map(|offset| Field {
                    offset: offset * 8,
                    layout: F64_LAYOUT,
                })
                .collect(),
        ),
    );
    LayoutTable(vec![aggregate, float, five])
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

pub(super) fn hfa_mode(rest_size: u64) -> PassMode {
    PassMode::Cast {
        pad_i32: false,
        cast: hfa_cast(rest_size),
    }
}

fn hfa_abi_for(layout: LayoutId, mode: &PassMode) -> AbiRecord {
    let arg = ArgAbi {
        layout,
        mode: mode.clone(),
    };
    AbiRecord {
        convention: Convention::Rust,
        args: vec![arg.clone()],
        ret: arg,
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    }
}

pub(super) fn hfa_abi(mode: &PassMode) -> AbiRecord {
    hfa_abi_for(HFA2, mode)
}

fn lower_hfa_at(
    layout: LayoutId,
    triple: &str,
    conv: CallConv,
    mode: &PassMode,
) -> Result<crate::abi::CallSignature, receipt::capability::Capability> {
    crate::abi::lower(
        &hfa_abi_for(layout, mode),
        &hfa_layouts(),
        conv,
        &triple.parse().expect("the target triple parses"),
    )
}

fn lower_hfa(
    triple: &str,
    conv: CallConv,
    mode: &PassMode,
) -> Result<crate::abi::CallSignature, receipt::capability::Capability> {
    lower_hfa_at(HFA2, triple, conv, mode)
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

fn homogeneous_shape(unit_size: u64, count: u64) -> (Vec<Type>, Vec<Type>) {
    let size = unit_size * count;
    let layouts = LayoutTable(vec![single(
        size,
        unit_size,
        Repr::Memory(Tail::Sized),
        Fields::Primitive,
    )]);
    let cast = CastTarget {
        prefix: Vec::new(),
        rest_offset: None,
        rest: Reg {
            kind: RegKind::Float,
            size: unit_size,
        },
        rest_size: size,
        rest_consecutive: true,
    };
    let arg = ArgAbi {
        layout: HFA2,
        mode: PassMode::Cast {
            pad_i32: false,
            cast,
        },
    };
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![arg.clone()],
        ret: arg,
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let lowered = crate::abi::lower(
        &abi,
        &layouts,
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    )
    .expect("a homogeneous float aggregate lowers");
    shape(&lowered)
}

pub(super) fn check_aarch64_consecutive_float_cast_signature() {
    for (triple, conv) in [
        (AARCH64_LINUX, CallConv::SystemV),
        (AARCH64_MACOS, CallConv::AppleAarch64),
        (AARCH64_WINDOWS, CallConv::WindowsFastcall),
        (AARCH64_ANDROID, CallConv::SystemV),
        (AARCH64_IOS, CallConv::AppleAarch64),
        (AARCH64_IOS_SIM, CallConv::AppleAarch64),
    ] {
        let lowered = lower_hfa(triple, conv, &hfa_mode(16))
            .expect("an AArch64 homogeneous float pair lowers");
        assert_eq!(
            shape(&lowered),
            (vec![types::F64, types::F64], vec![types::F64, types::F64]),
            "wrong homogeneous float pair shape for {triple}"
        );
    }
    for unit_size in [4, 8] {
        let ty = if unit_size == 4 {
            types::F32
        } else {
            types::F64
        };
        for count in 1..=4usize {
            assert_eq!(
                homogeneous_shape(unit_size, u64::try_from(count).expect("the count fits")),
                (vec![ty; count], vec![ty; count]),
                "wrong homogeneous float shape for unit {unit_size} count {count}"
            );
        }
    }
}

pub(super) fn check_consecutive_float_cast_is_target_bounded() {
    assert!(
        lower_hfa(X86_64_LINUX, CallConv::SystemV, &hfa_mode(16)).is_err(),
        "a consecutive homogeneous float pair lowers outside AArch64"
    );
}

pub(super) fn check_consecutive_cast_boundaries_are_typed_refusals() {
    let mut prefixed = hfa_cast(8);
    prefixed.prefix.push(Reg {
        kind: RegKind::Float,
        size: 8,
    });
    let mut integer = hfa_cast(16);
    integer.rest.kind = RegKind::Integer;
    let mut shifted = hfa_cast(8);
    shifted.rest_offset = Some(8);
    for (layout, mut cast) in [
        (HFA2, prefixed),
        (HFA2, integer),
        (HFA2, shifted),
        (HFA2, hfa_cast(12)),
        (HFA5, hfa_cast(40)),
    ] {
        cast.rest_consecutive = true;
        assert!(
            lower_hfa_at(
                layout,
                AARCH64_LINUX,
                CallConv::SystemV,
                &PassMode::Cast {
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
        promoted: Vec::new(),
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
