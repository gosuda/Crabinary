//! ABI-shape tests for pointer-indirect memory arguments.

use cranelift_codegen::ir::types;
use instance::abi::{AbiRecord, ArgAbi, Convention, Extension, PassMode};

use super::{BIG, U64, U128, X86_64_LINUX, direct_u64, indirect_big, layouts};

fn check_indirect_memory_argument_abi_is_one_pointer() {
    let abi = AbiRecord {
        convention: Convention::Rust,
        args: vec![indirect_big()],
        ret: ArgAbi {
            layout: U64,
            mode: PassMode::Ignore,
        },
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
    .expect("the pointer-indirect argument has an ABI lowering");
    assert_eq!(lowered.signature.params.len(), 1);
    assert_eq!(lowered.signature.params[0].value_type, types::I64);
    assert_eq!(lowered.signature.returns.len(), 0);
}

fn check_indirect_pointer_after_spilled_i128_boundary_is_refused() {
    let five_words = vec![
        direct_u64(),
        direct_u64(),
        direct_u64(),
        direct_u64(),
        direct_u64(),
    ];
    let wide = ArgAbi {
        layout: U128,
        mode: PassMode::Direct(Extension::None),
    };
    let mut args = five_words;
    args.push(wide);
    args.push(indirect_big());
    let abi = AbiRecord {
        convention: Convention::Rust,
        args,
        ret: ArgAbi {
            layout: U64,
            mode: PassMode::Ignore,
        },
        variadic: false,
        fixed_count: 7,
        promoted: Vec::new(),
        can_unwind: false,
    };
    let Err(capability) = crate::abi::lower(
        &abi,
        &layouts(),
        cranelift_codegen::isa::CallConv::SystemV,
        &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
    ) else {
        panic!("an indirect integer slot after a spilled i128 boundary is refused");
    };
    assert_eq!(capability.name(), "unknown");
}

fn check_non_pointer_indirect_arguments_are_typed_refusals() {
    for mode in [
        PassMode::Indirect {
            stack_align: Some(16),
            unsized_meta: false,
        },
        PassMode::Indirect {
            stack_align: None,
            unsized_meta: true,
        },
    ] {
        let abi = AbiRecord {
            convention: Convention::Rust,
            args: vec![ArgAbi { layout: BIG, mode }],
            ret: ArgAbi {
                layout: U64,
                mode: PassMode::Ignore,
            },
            variadic: false,
            fixed_count: 1,
            promoted: Vec::new(),
            can_unwind: false,
        };
        let Err(capability) = crate::abi::lower(
            &abi,
            &layouts(),
            cranelift_codegen::isa::CallConv::SystemV,
            &X86_64_LINUX.parse().expect("the x86-64 triple parses"),
        ) else {
            panic!("unsupported indirect shapes stay refused");
        };
        assert_eq!(capability.name(), "unknown");
    }
}

#[test]
fn indirect_memory_argument_abi_is_one_pointer() {
    check_indirect_memory_argument_abi_is_one_pointer();
}

#[test]
fn indirect_pointer_after_spilled_i128_boundary_is_refused() {
    check_indirect_pointer_after_spilled_i128_boundary_is_refused();
}

#[test]
fn non_pointer_indirect_arguments_are_typed_refusals() {
    check_non_pointer_indirect_arguments_are_typed_refusals();
}
