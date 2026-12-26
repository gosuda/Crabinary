use cranelift_codegen::isa::CallConv;
use instance::abi::{ArgAbi, Extension, PassMode};
use instance::layout::{Fields, LayoutId, Repr, Scalar};

use super::AARCH64_LINUX;
use super::cast_abi::{U64, cast_abi, cast_arg, cast_layouts, single};
use crate::abi::Passing;

fn check_aarch64_wide_integer_odd_skip_pressures_cast() {
    let scalar = ArgAbi {
        layout: U64,
        mode: PassMode::Direct(Extension::None),
    };
    let wide = ArgAbi {
        layout: LayoutId(2),
        mode: PassMode::Direct(Extension::None),
    };
    let mut abi = cast_abi(16);
    abi.ret = scalar.clone();
    abi.args = [
        scalar.clone(),
        wide,
        scalar.clone(),
        scalar.clone(),
        scalar.clone(),
        cast_arg(16),
        scalar,
    ]
    .into();
    abi.fixed_count = 7;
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
    let lowered = crate::abi::lower(
        &abi,
        &layouts,
        CallConv::SystemV,
        &AARCH64_LINUX.parse().expect("the AArch64 triple parses"),
    )
    .expect("the wide-integer pressure ABI lowers");
    let Passing::Cast(plan) = lowered.args[5] else {
        panic!("the pressure argument is not a cast")
    };
    assert_eq!(plan.register_padding(), 1);
    assert_eq!(lowered.signature.params.len(), 9);
}

#[test]
fn aarch64_wide_integer_odd_skip_pressures_cast() {
    check_aarch64_wide_integer_odd_skip_pressures_cast();
}
