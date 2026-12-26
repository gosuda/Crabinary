//! ABI-shape tests for pointer-indirect memory returns.

use cranelift_codegen::ir::{ArgumentPurpose, types};
use instance::abi::{AbiRecord, Convention};

use super::super::X86_64_LINUX;
use super::super::indirect_memory_arguments::{BIG, direct_u64, indirect, layouts};

fn check_indirect_memory_return_abi_is_a_struct_return_pointer() {
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![direct_u64()],
        ret: indirect(BIG),
        variadic: false,
        fixed_count: 1,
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

#[test]
fn indirect_memory_return_abi_is_a_struct_return_pointer() {
    check_indirect_memory_return_abi_is_a_struct_return_pointer();
}
