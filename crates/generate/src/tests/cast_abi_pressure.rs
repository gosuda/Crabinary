use cranelift_codegen::isa::CallConv;
use instance::abi::{ArgAbi, Extension, PassMode};

use super::X86_64_LINUX;
use super::cast_abi::{U64, cast_abi, cast_arg, cast_layouts};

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

#[test]
fn cast_register_pressure_is_fail_closed() {
    check_cast_register_pressure_is_fail_closed();
}
