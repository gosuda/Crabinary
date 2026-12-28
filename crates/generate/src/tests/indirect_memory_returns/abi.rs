//! ABI-shape tests for pointer-indirect memory returns.

use cranelift_codegen::ir::{ArgumentPurpose, types};
use instance::abi::{AbiRecord, ArgAbi, Convention, Extension, PassMode};

use super::super::X86_64_LINUX;
use super::super::indirect_memory_arguments::{BIG, U128, direct_u64, indirect, layouts};

fn check_indirect_memory_return_abi_is_a_struct_return_pointer() {
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![direct_u64()],
        ret: indirect(BIG),
        variadic: false,
        fixed_count: 1,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let lowered = crate::abi::lower(
        &abi,
        &layouts(),
        cranelift_codegen::isa::CallConv::SystemV,
        &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
    )
    .expect("the pointer-indirect return has an ABI lowering");
    assert_eq!(lowered.signature.params.len(), 2);
    assert_eq!(lowered.signature.params[0].value_type, types::I64);
    assert_eq!(
        lowered.signature.params[0].purpose,
        ArgumentPurpose::StructReturn
    );
    assert_eq!(lowered.signature.params[1].value_type, types::I64);
    assert_eq!(lowered.signature.returns.len(), 0);
}

fn check_indirect_return_integer_after_spilled_i128_boundary_is_refused() {
    let wide = ArgAbi {
        layout: U128,
        mode: PassMode::Direct(Extension::None),
    };
    let mut args = vec![direct_u64(), direct_u64(), direct_u64(), direct_u64()];
    args.push(wide);
    args.push(direct_u64());
    let abi = AbiRecord {
        convention: Convention::Rust,
        args,
        ret: indirect(BIG),
        variadic: false,
        fixed_count: 6,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let Err(capability) = crate::abi::lower(
        &abi,
        &layouts(),
        cranelift_codegen::isa::CallConv::SystemV,
        &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
    ) else {
        panic!("an integer after the hidden-pointer i128 boundary is refused");
    };
    assert_eq!(capability.name(), "unknown");
}

#[test]
fn indirect_memory_return_abi_is_a_struct_return_pointer() {
    check_indirect_memory_return_abi_is_a_struct_return_pointer();
}

#[test]
fn indirect_return_integer_after_spilled_i128_boundary_is_refused() {
    check_indirect_return_integer_after_spilled_i128_boundary_is_refused();
}
