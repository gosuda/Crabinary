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

#[test]
fn aarch64_wide_integer_odd_skip_pressures_cast() {
    check_aarch64_wide_integer_odd_skip_pressures_cast();
}
