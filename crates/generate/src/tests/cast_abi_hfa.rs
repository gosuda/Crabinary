use cranelift_codegen::ir::{Type, types};
use cranelift_codegen::isa::CallConv;
use instance::abi::{AbiRecord, ArgAbi, CastTarget, Convention, PassMode, Reg, RegKind};
use instance::layout::{Field, Fields, LayoutId, LayoutTable, Repr, Scalar, Tail};

use super::cast_abi::single;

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
    for mut cast in [prefixed, integer, hfa_cast(12), hfa_cast(40)] {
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
